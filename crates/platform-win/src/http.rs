//! Zero-dependency native Windows HTTPS/HTTP JSON client powered by `WinHttp` (`winhttp.dll`).
//! Automatically respects Windows system proxies & TLS 1.3 without adding OpenSSL/rustls bloat,
//! supporting both cloud OpenAI-compatible endpoints and local `http://127.0.0.1` Ollama servers.

use crate::PlatformError;

#[derive(Clone, Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedUrl {
    https: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

fn parse_http_url(url: &str) -> Result<ParsedUrl, PlatformError> {
    let trimmed = url.trim();
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(PlatformError::Win32(
            "接口地址必须以 https:// 或 http:// 开头".into(),
        ));
    };

    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        return Err(PlatformError::Win32("接口地址缺少有效主机名".into()));
    }

    let default_port = if https { 443 } else { 80 };
    let (host, port) = if let Some(colon) = authority.rfind(':') {
        let host_part = &authority[..colon];
        let port_part = &authority[colon + 1..];
        if !host_part.is_empty() && port_part.chars().all(|c| c.is_ascii_digit()) {
            let p = port_part
                .parse::<u16>()
                .map_err(|_| PlatformError::Win32("接口端口号无效".into()))?;
            (host_part.to_string(), p)
        } else {
            (authority.to_string(), default_port)
        }
    } else {
        (authority.to_string(), default_port)
    };

    Ok(ParsedUrl {
        https,
        host,
        port,
        path_and_query,
    })
}

/// Sends an HTTP/HTTPS `POST` request with a UTF-8 JSON body and optional Bearer token.
#[cfg(windows)]
pub fn post_json(
    url: &str,
    bearer_token: Option<&str>,
    json_body: &[u8],
    timeout_ms: u32,
) -> Result<HttpResponse, PlatformError> {
    use std::ffi::c_void;
    use windows::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
        WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect,
        WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders,
        WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    };
    use windows::core::PCWSTR;

    struct HandleGuard(*mut c_void);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let parsed = parse_http_url(url)?;
    let timeout = timeout_ms.clamp(3_000, 180_000) as i32;

    let ua = to_wide("Aperturea/1.5 (Windows Native)");
    let session = unsafe {
        WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if session.is_null() {
        return Err(PlatformError::Win32("无法初始化 Windows WinHTTP 网络会话".into()));
    }
    let session_guard = HandleGuard(session);

    unsafe {
        let _ = WinHttpSetTimeouts(session_guard.0, 10_000, 15_000, timeout, timeout);
    }

    let host_w = to_wide(&parsed.host);
    let conn = unsafe { WinHttpConnect(session_guard.0, PCWSTR(host_w.as_ptr()), parsed.port, 0) };
    if conn.is_null() {
        return Err(PlatformError::Win32(format!(
            "无法连接主机 {}:{}",
            parsed.host, parsed.port
        )));
    }
    let conn_guard = HandleGuard(conn);

    let verb_w = to_wide("POST");
    let path_w = to_wide(&parsed.path_and_query);
    let flags = if parsed.https {
        WINHTTP_FLAG_SECURE
    } else {
        Default::default()
    };
    let req = unsafe {
        WinHttpOpenRequest(
            conn_guard.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        )
    };
    if req.is_null() {
        return Err(PlatformError::Win32("创建 HTTP 请求失败".into()));
    }
    let req_guard = HandleGuard(req);

    let mut headers = String::from("Content-Type: application/json; charset=utf-8\r\nAccept: application/json\r\n");
    if let Some(tok) = bearer_token.map(str::trim).filter(|t| !t.is_empty()) {
        headers.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    let headers_w = to_wide(&headers);
    unsafe {
        WinHttpAddRequestHeaders(
            req_guard.0,
            &headers_w[..headers_w.len() - 1],
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        )
        .map_err(|e| PlatformError::Win32(format!("设置请求头失败: {e}")))?;

        let body_len = u32::try_from(json_body.len())
            .map_err(|_| PlatformError::Win32("请求体过大".into()))?;
        WinHttpSendRequest(
            req_guard.0,
            None,
            Some(json_body.as_ptr() as *const c_void),
            body_len,
            body_len,
            0,
        )
        .map_err(|e| PlatformError::Win32(format!("发送网络请求失败（请检查网络/代理/地址）: {e}")))?;

        WinHttpReceiveResponse(req_guard.0, std::ptr::null_mut())
            .map_err(|e| PlatformError::Win32(format!("等待模型响应超时或连接中断: {e}")))?;
    }

    let mut status_code: u32 = 0;
    let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            req_guard.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status_code as *mut u32).cast::<c_void>()),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| PlatformError::Win32(format!("读取 HTTP 状态码失败: {e}")))?;
    }

    const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
    let mut out = Vec::with_capacity(4096);
    loop {
        let mut avail: u32 = 0;
        unsafe {
            WinHttpQueryDataAvailable(req_guard.0, &mut avail)
                .map_err(|e| PlatformError::Win32(format!("查询响应流失败: {e}")))?;
        }
        if avail == 0 {
            break;
        }
        let to_read = (avail as usize).min(65_536);
        if out.len().saturating_add(to_read) > MAX_RESPONSE_BYTES {
            return Err(PlatformError::Win32("模型返回体超过安全上限 (8MB)".into()));
        }
        let mut chunk = vec![0u8; to_read];
        let mut read: u32 = 0;
        unsafe {
            WinHttpReadData(
                req_guard.0,
                chunk.as_mut_ptr().cast::<c_void>(),
                to_read as u32,
                &mut read,
            )
            .map_err(|e| PlatformError::Win32(format!("读取响应内容失败: {e}")))?;
        }
        if read == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..read as usize]);
    }

    let body = String::from_utf8_lossy(&out).into_owned();
    Ok(HttpResponse {
        status: status_code as u16,
        body,
    })
}

#[cfg(not(windows))]
pub fn post_json(
    _url: &str,
    _bearer_token: Option<&str>,
    _json_body: &[u8],
    _timeout_ms: u32,
) -> Result<HttpResponse, PlatformError> {
    Err(PlatformError::Win32("当前平台不支持 WinHTTP".into()))
}

/// Probes a URL with an HTTP `HEAD` request without auto-following redirects and returns
/// the `Location` header target when a `301/302/303/307/308` redirect is received.
#[cfg(windows)]
pub fn probe_redirect_location(url: &str, timeout_ms: u32) -> Result<String, PlatformError> {
    use std::ffi::c_void;
    use windows::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION,
        WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReceiveResponse, WinHttpSendRequest,
        WinHttpSetOption, WinHttpSetTimeouts,
    };
    use windows::core::PCWSTR;

    struct HandleGuard(*mut c_void);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let parsed = parse_http_url(url)?;
    let timeout = timeout_ms.clamp(3_000, 60_000) as i32;
    let ua = to_wide("Aperturea/1.5 (Windows Native)");
    let session = unsafe {
        WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if session.is_null() {
        return Err(PlatformError::Win32("无法初始化 WinHTTP 会话".into()));
    }
    let session_guard = HandleGuard(session);
    unsafe {
        let _ = WinHttpSetTimeouts(session_guard.0, timeout, timeout, timeout, timeout);
    }

    let host_w = to_wide(&parsed.host);
    let conn = unsafe { WinHttpConnect(session_guard.0, PCWSTR(host_w.as_ptr()), parsed.port, 0) };
    if conn.is_null() {
        return Err(PlatformError::Win32(format!(
            "连接失败: {}:{}",
            parsed.host, parsed.port
        )));
    }
    let conn_guard = HandleGuard(conn);

    let verb_w = to_wide("HEAD");
    let path_w = to_wide(&parsed.path_and_query);
    let flags = if parsed.https {
        WINHTTP_FLAG_SECURE
    } else {
        Default::default()
    };
    let req = unsafe {
        WinHttpOpenRequest(
            conn_guard.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        )
    };
    if req.is_null() {
        return Err(PlatformError::Win32("创建探测请求失败".into()));
    }
    let req_guard = HandleGuard(req);

    let policy_bytes = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_le_bytes();
    unsafe {
        let _ = WinHttpSetOption(
            Some(req_guard.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy_bytes),
        );
        WinHttpSendRequest(req_guard.0, None, None, 0, 0, 0)
            .map_err(|e| PlatformError::Win32(format!("发送探测请求失败: {e}")))?;
        WinHttpReceiveResponse(req_guard.0, std::ptr::null_mut())
            .map_err(|e| PlatformError::Win32(format!("等待探测响应失败: {e}")))?;
    }

    let mut status: u32 = 0;
    let mut status_len = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            req_guard.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast::<c_void>()),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| PlatformError::Win32(format!("读取状态码失败: {e}")))?;
    }

    if !matches!(status, 301 | 302 | 303 | 307 | 308) {
        return Err(PlatformError::Win32(format!("未返回重定向 (HTTP {status})")));
    }

    let mut loc_buf = vec![0u16; 2048];
    let mut loc_bytes = (loc_buf.len() * 2) as u32;
    unsafe {
        WinHttpQueryHeaders(
            req_guard.0,
            WINHTTP_QUERY_LOCATION,
            PCWSTR::null(),
            Some(loc_buf.as_mut_ptr().cast::<c_void>()),
            &mut loc_bytes,
            std::ptr::null_mut(),
        )
        .map_err(|e| PlatformError::Win32(format!("读取重定向地址失败: {e}")))?;
    }
    let len_u16 = (loc_bytes as usize) / 2;
    let loc = String::from_utf16_lossy(&loc_buf[..len_u16])
        .trim_matches('\0')
        .trim()
        .to_string();
    if loc.starts_with("http://") || loc.starts_with("https://") {
        Ok(loc)
    } else if loc.starts_with('/') {
        let scheme = if parsed.https { "https" } else { "http" };
        Ok(format!("{scheme}://{}{loc}", parsed.host))
    } else {
        Err(PlatformError::Win32(format!("无法解析重定向目标: {loc}")))
    }
}

#[cfg(not(windows))]
pub fn probe_redirect_location(_url: &str, _timeout_ms: u32) -> Result<String, PlatformError> {
    Err(PlatformError::Win32("当前平台不支持 WinHTTP".into()))
}

/// Performs an HTTP/HTTPS `GET` request returning a UTF-8 text body, following up to 8 redirects.
#[cfg(windows)]
pub fn get_text(
    url: &str,
    timeout_ms: u32,
    max_bytes: usize,
) -> Result<HttpResponse, PlatformError> {
    use std::ffi::c_void;
    use windows::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION,
        WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    };
    use windows::core::PCWSTR;

    struct HandleGuard(*mut c_void);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let timeout = timeout_ms.clamp(3_000, 120_000) as i32;
    let ua = to_wide("Aperturea/1.5 (Windows Native)");
    let session = unsafe {
        WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if session.is_null() {
        return Err(PlatformError::Win32("无法初始化 WinHTTP 会话".into()));
    }
    let session_guard = HandleGuard(session);
    unsafe {
        let _ = WinHttpSetTimeouts(session_guard.0, timeout, timeout, timeout, timeout);
    }

    let mut current_url = url.to_string();
    for _hop in 0..8 {
        let parsed = parse_http_url(&current_url)?;
        let host_w = to_wide(&parsed.host);
        let conn =
            unsafe { WinHttpConnect(session_guard.0, PCWSTR(host_w.as_ptr()), parsed.port, 0) };
        if conn.is_null() {
            return Err(PlatformError::Win32(format!(
                "连接失败: {}:{}",
                parsed.host, parsed.port
            )));
        }
        let conn_guard = HandleGuard(conn);

        let verb_w = to_wide("GET");
        let path_w = to_wide(&parsed.path_and_query);
        let flags = if parsed.https {
            WINHTTP_FLAG_SECURE
        } else {
            Default::default()
        };
        let req = unsafe {
            WinHttpOpenRequest(
                conn_guard.0,
                PCWSTR(verb_w.as_ptr()),
                PCWSTR(path_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            )
        };
        if req.is_null() {
            return Err(PlatformError::Win32("创建 GET 请求失败".into()));
        }
        let req_guard = HandleGuard(req);

        let policy_bytes = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_le_bytes();
        unsafe {
            let _ = WinHttpSetOption(
                Some(req_guard.0),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&policy_bytes),
            );
            WinHttpSendRequest(req_guard.0, None, None, 0, 0, 0)
                .map_err(|e| PlatformError::Win32(format!("发送请求失败: {e}")))?;
            WinHttpReceiveResponse(req_guard.0, std::ptr::null_mut())
                .map_err(|e| PlatformError::Win32(format!("等待响应失败: {e}")))?;
        }

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        unsafe {
            WinHttpQueryHeaders(
                req_guard.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status as *mut u32).cast::<c_void>()),
                &mut status_len,
                std::ptr::null_mut(),
            )
            .map_err(|e| PlatformError::Win32(format!("读取状态码失败: {e}")))?;
        }

        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let mut loc_buf = vec![0u16; 2048];
            let mut loc_bytes = (loc_buf.len() * 2) as u32;
            unsafe {
                WinHttpQueryHeaders(
                    req_guard.0,
                    WINHTTP_QUERY_LOCATION,
                    PCWSTR::null(),
                    Some(loc_buf.as_mut_ptr().cast::<c_void>()),
                    &mut loc_bytes,
                    std::ptr::null_mut(),
                )
                .map_err(|e| PlatformError::Win32(format!("读取重定向地址失败: {e}")))?;
            }
            let len_u16 = (loc_bytes as usize) / 2;
            let loc = String::from_utf16_lossy(&loc_buf[..len_u16])
                .trim_matches('\0')
                .trim()
                .to_string();
            if loc.starts_with("http://") || loc.starts_with("https://") {
                current_url = loc;
            } else if loc.starts_with('/') {
                let scheme = if parsed.https { "https" } else { "http" };
                current_url = format!("{scheme}://{}{loc}", parsed.host);
            } else {
                return Err(PlatformError::Win32(format!("无法解析重定向目标: {loc}")));
            }
            continue;
        }

        let cap = max_bytes.clamp(1024, 4 * 1024 * 1024);
        let mut out = Vec::with_capacity(4096);
        loop {
            let mut avail: u32 = 0;
            unsafe {
                WinHttpQueryDataAvailable(req_guard.0, &mut avail)
                    .map_err(|e| PlatformError::Win32(format!("查询响应流失败: {e}")))?;
            }
            if avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(65_536);
            if out.len().saturating_add(to_read) > cap {
                return Err(PlatformError::Win32("响应体超过安全上限".into()));
            }
            let mut chunk = vec![0u8; to_read];
            let mut read: u32 = 0;
            unsafe {
                WinHttpReadData(
                    req_guard.0,
                    chunk.as_mut_ptr().cast::<c_void>(),
                    to_read as u32,
                    &mut read,
                )
                .map_err(|e| PlatformError::Win32(format!("读取响应失败: {e}")))?;
            }
            if read == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..read as usize]);
        }

        return Ok(HttpResponse {
            status: status as u16,
            body: String::from_utf8_lossy(&out).into_owned(),
        });
    }

    Err(PlatformError::Win32("重定向次数过多".into()))
}

#[cfg(not(windows))]
pub fn get_text(
    _url: &str,
    _timeout_ms: u32,
    _max_bytes: usize,
) -> Result<HttpResponse, PlatformError> {
    Err(PlatformError::Win32("当前平台不支持 WinHTTP".into()))
}

/// Downloads a binary file over HTTP/HTTPS via native WinHTTP, following 301/302/303/307/308
/// redirects cleanly (required for `hf-mirror.com` / HuggingFace Xet CDN) and atomically
/// writing to `dest_path` via a `.part` temporary file.
#[cfg(windows)]
pub fn download_file(
    url: &str,
    dest_path: &std::path::Path,
    timeout_ms: u32,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<u64, PlatformError> {
    use std::ffi::c_void;
    use std::io::Write as _;
    use windows::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_CONTENT_LENGTH,
        WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
        WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    };
    use windows::core::PCWSTR;

    struct HandleGuard(*mut c_void);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    if let Some(parent) = dest_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let timeout = timeout_ms.clamp(10_000, 300_000) as i32;
    let ua = to_wide("Aperturea/1.5 (Windows Native)");
    let session = unsafe {
        WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if session.is_null() {
        return Err(PlatformError::Win32("无法初始化 WinHTTP 下载会话".into()));
    }
    let session_guard = HandleGuard(session);
    unsafe {
        let _ = WinHttpSetTimeouts(session_guard.0, 15_000, 20_000, timeout, timeout);
    }

    let mut current_url = url.to_string();
    for _hop in 0..8 {
        let parsed = parse_http_url(&current_url)?;
        let host_w = to_wide(&parsed.host);
        let conn = unsafe {
            WinHttpConnect(session_guard.0, PCWSTR(host_w.as_ptr()), parsed.port, 0)
        };
        if conn.is_null() {
            return Err(PlatformError::Win32(format!(
                "下载连接失败: {}:{}",
                parsed.host, parsed.port
            )));
        }
        let conn_guard = HandleGuard(conn);

        let verb_w = to_wide("GET");
        let path_w = to_wide(&parsed.path_and_query);
        let flags = if parsed.https {
            WINHTTP_FLAG_SECURE
        } else {
            Default::default()
        };
        let req = unsafe {
            WinHttpOpenRequest(
                conn_guard.0,
                PCWSTR(verb_w.as_ptr()),
                PCWSTR(path_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            )
        };
        if req.is_null() {
            return Err(PlatformError::Win32("创建下载请求失败".into()));
        }
        let req_guard = HandleGuard(req);

        // Handle redirects manually so 308 Permanent Redirect & cross-scheme redirects work reliably
        let policy_bytes = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_le_bytes();
        unsafe {
            let _ = WinHttpSetOption(
                Some(req_guard.0),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&policy_bytes),
            );
            WinHttpSendRequest(req_guard.0, None, None, 0, 0, 0)
                .map_err(|e| PlatformError::Win32(format!("下载请求发送失败: {e}")))?;
            WinHttpReceiveResponse(req_guard.0, std::ptr::null_mut())
                .map_err(|e| PlatformError::Win32(format!("等待下载响应失败: {e}")))?;
        }

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        unsafe {
            WinHttpQueryHeaders(
                req_guard.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status as *mut u32).cast::<c_void>()),
                &mut status_len,
                std::ptr::null_mut(),
            )
            .map_err(|e| PlatformError::Win32(format!("读取下载状态码失败: {e}")))?;
        }

        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let mut loc_buf = vec![0u16; 2048];
            let mut loc_bytes = (loc_buf.len() * 2) as u32;
            unsafe {
                WinHttpQueryHeaders(
                    req_guard.0,
                    WINHTTP_QUERY_LOCATION,
                    PCWSTR::null(),
                    Some(loc_buf.as_mut_ptr().cast::<c_void>()),
                    &mut loc_bytes,
                    std::ptr::null_mut(),
                )
                .map_err(|e| PlatformError::Win32(format!("读取重定向地址失败: {e}")))?;
            }
            let len_u16 = (loc_bytes as usize) / 2;
            let loc = String::from_utf16_lossy(&loc_buf[..len_u16])
                .trim_matches('\0')
                .trim()
                .to_string();
            if loc.starts_with("http://") || loc.starts_with("https://") {
                current_url = loc;
            } else if loc.starts_with('/') {
                let scheme = if parsed.https { "https" } else { "http" };
                current_url = format!("{scheme}://{}{loc}", parsed.host);
            } else {
                return Err(PlatformError::Win32(format!("无法解析重定向目标: {loc}")));
            }
            continue;
        }

        if status != 200 {
            return Err(PlatformError::Win32(format!("下载失败 (HTTP {status})")));
        }

        let mut content_len: u32 = 0;
        let mut cl_size = std::mem::size_of::<u32>() as u32;
        let total_expected = unsafe {
            WinHttpQueryHeaders(
                req_guard.0,
                WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut content_len as *mut u32).cast::<c_void>()),
                &mut cl_size,
                std::ptr::null_mut(),
            )
            .ok()
            .filter(|_| content_len > 0)
            .map(|_| content_len as u64)
        };

        let tmp_path = dest_path.with_extension("part");
        let mut file = std::fs::File::create(&tmp_path)?;
        let mut downloaded = 0u64;
        const MAX_MODEL_BYTES: u64 = 128 * 1024 * 1024;

        loop {
            let mut avail: u32 = 0;
            unsafe {
                WinHttpQueryDataAvailable(req_guard.0, &mut avail)
                    .map_err(|e| PlatformError::Win32(format!("查询下载流失败: {e}")))?;
            }
            if avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(131_072);
            let mut buf = vec![0u8; to_read];
            let mut read: u32 = 0;
            unsafe {
                WinHttpReadData(
                    req_guard.0,
                    buf.as_mut_ptr().cast::<c_void>(),
                    to_read as u32,
                    &mut read,
                )
                .map_err(|e| PlatformError::Win32(format!("读取下载数据失败: {e}")))?;
            }
            if read == 0 {
                break;
            }
            downloaded += read as u64;
            if downloaded > MAX_MODEL_BYTES {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(PlatformError::Win32("下载文件超出安全上限 (128MB)".into()));
            }
            file.write_all(&buf[..read as usize])?;
            on_progress(downloaded, total_expected);
        }
        file.flush()?;
        drop(file);

        if dest_path.exists() {
            let _ = std::fs::remove_file(dest_path);
        }
        std::fs::rename(&tmp_path, dest_path)?;
        return Ok(downloaded);
    }

    Err(PlatformError::Win32("下载重定向次数过多".into()))
}

#[cfg(not(windows))]
pub fn download_file(
    _url: &str,
    _dest_path: &std::path::Path,
    _timeout_ms: u32,
    _on_progress: impl FnMut(u64, Option<u64>),
) -> Result<u64, PlatformError> {
    Err(PlatformError::Win32("当前平台不支持 WinHTTP 下载".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cloud_and_local_openai_urls() {
        let cloud = parse_http_url("https://api.deepseek.com/v1/chat/completions").unwrap();
        assert!(cloud.https);
        assert_eq!(cloud.host, "api.deepseek.com");
        assert_eq!(cloud.port, 443);
        assert_eq!(cloud.path_and_query, "/v1/chat/completions");

        let local = parse_http_url("http://127.0.0.1:11434/v1/chat/completions").unwrap();
        assert!(!local.https);
        assert_eq!(local.host, "127.0.0.1");
        assert_eq!(local.port, 11434);
        assert_eq!(local.path_and_query, "/v1/chat/completions");

        assert!(parse_http_url("ftp://example.com/v1").is_err());
    }
}
