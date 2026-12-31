//! Bounded HTTPS transport with one policy checked before every request.
use super::{USER_AGENT, parse_version};
use anyhow::{Context, Result, ensure};
use std::time::{Duration, Instant};

const MAX_URL_BYTES: usize = 16 * 1024;
const MAX_REDIRECTS: usize = 5;
const TOTAL_TIMEOUT: Duration = Duration::from_secs(120);
const CHUNK_BYTES: usize = 32 * 1024;
#[cfg(any(target_os = "linux", test))]
const MAX_HEADER_BYTES: usize = 64 * 1024;

struct UrlParts<'a> {
    host: &'a str,
    path: &'a str,
    query: bool,
}

fn parse_url(url: &str) -> Result<UrlParts<'_>> {
    ensure!(
        url.len() <= MAX_URL_BYTES && url.is_ascii(),
        "Invalid update URL"
    );
    ensure!(
        !url.bytes()
            .any(|b| b <= b' ' || b == 0x7f || b == b'\\' || b == b'#'),
        "Unsafe update URL"
    );
    let rest = url
        .strip_prefix("https://")
        .context("Only HTTPS update URLs are allowed")?;
    let slash = rest.find('/').context("Update URL has no path")?;
    let (host, resource) = rest.split_at(slash);
    ensure!(
        matches!(
            host,
            "api.github.com"
                | "github.com"
                | "objects.githubusercontent.com"
                | "release-assets.githubusercontent.com"
        ),
        "Disallowed update host"
    );
    let (path, query) = resource
        .split_once('?')
        .map_or((resource, false), |(p, _)| (p, true));
    ensure!(
        !path.contains('%') && !path.split('/').any(|p| p == "." || p == ".."),
        "Unsafe update URL path"
    );
    let bytes = resource.as_bytes();
    let mut position = 0;
    while position < bytes.len() {
        if bytes[position] == b'%' {
            let encoded = bytes
                .get(position + 1..position + 3)
                .context("Invalid URL escape")?;
            let value = u8::from_str_radix(std::str::from_utf8(encoded)?, 16)
                .context("Invalid URL escape")?;
            ensure!(
                value > 0x1f && value != 0x7f,
                "Control character in update URL"
            );
            position += 3;
        } else {
            position += 1;
        }
    }
    Ok(UrlParts { host, path, query })
}

pub(super) fn allowed_host_url(url: &str) -> bool {
    parse_url(url).is_ok()
}

fn canonical_tag(tag: &str) -> bool {
    parse_version(tag).is_some_and(|(major, minor, patch)| {
        let version = format!("{major}.{minor}.{patch}");
        tag == version || tag == format!("v{version}")
    })
}

fn valid_asset_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

fn asset_path(path: &str) -> bool {
    path.strip_prefix("/flochiii/stutter-watch/releases/download/")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(tag, name)| canonical_tag(tag) && valid_asset_name(name))
}

pub fn is_release_asset_url(url: &str, tag: &str, name: &str) -> bool {
    canonical_tag(tag)
        && valid_asset_name(name)
        && url
            == format!("https://github.com/flochiii/stutter-watch/releases/download/{tag}/{name}")
}

pub fn is_release_page_url(url: &str) -> bool {
    parse_url(url).is_ok_and(|parts| {
        parts.host == "github.com"
            && !parts.query
            && (matches!(
                parts.path,
                "/flochiii/stutter-watch/releases" | "/flochiii/stutter-watch/releases/latest"
            ) || parts
                .path
                .strip_prefix("/flochiii/stutter-watch/releases/tag/")
                .is_some_and(canonical_tag))
    })
}

enum Policy {
    Metadata,
    Asset(String),
}

impl Policy {
    fn initial(url: &str) -> Result<Self> {
        let parts = parse_url(url)?;
        if url == super::super::RELEASES_API_URL {
            Ok(Self::Metadata)
        } else {
            ensure!(
                parts.host == "github.com" && !parts.query && asset_path(parts.path),
                "Disallowed initial release URL"
            );
            Ok(Self::Asset(parts.path.to_owned()))
        }
    }

    fn allows(&self, url: &str) -> bool {
        parse_url(url).is_ok_and(|parts| match self {
            Self::Metadata => url == super::super::RELEASES_API_URL,
            Self::Asset(original) if parts.host == "github.com" => parts.path == original,
            Self::Asset(_) => {
                matches!(
                    parts.host,
                    "objects.githubusercontent.com" | "release-assets.githubusercontent.com"
                ) && parts
                    .path
                    .strip_prefix("/github-production-release-asset")
                    .is_some_and(|suffix| suffix.starts_with('/') || suffix.starts_with('-'))
            }
        })
    }
}

enum Response {
    Body(Vec<u8>),
    Redirect(String),
}

fn remaining(deadline: Instant) -> Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .context("Update request exceeded its total timeout")
}

fn redirect_url(current: &str, location: &str) -> Result<String> {
    if location.starts_with("https://") {
        Ok(location.to_owned())
    } else if location.starts_with('/') && !location.starts_with("//") {
        Ok(format!("https://{}{}", parse_url(current)?.host, location))
    } else {
        anyhow::bail!("Unsupported update redirect")
    }
}

pub fn http_get<F>(url: &str, max_bytes: usize, progress: F) -> Result<Vec<u8>>
where
    F: Fn(u8),
{
    get_with(
        url,
        max_bytes,
        Instant::now() + TOTAL_TIMEOUT,
        &progress,
        |url, limit, deadline, progress| {
            #[cfg(windows)]
            {
                windows_once(url, limit, deadline, progress)
            }
            #[cfg(target_os = "linux")]
            {
                linux_once(url, limit, deadline, progress)
            }
        },
    )
}

fn get_with<F>(
    url: &str,
    max_bytes: usize,
    deadline: Instant,
    progress: &dyn Fn(u8),
    mut fetch: F,
) -> Result<Vec<u8>>
where
    F: FnMut(&str, usize, Instant, &dyn Fn(u8)) -> Result<Response>,
{
    let policy = Policy::initial(url)?;
    let mut current = url.to_owned();
    for redirects in 0..=MAX_REDIRECTS {
        remaining(deadline)?;
        ensure!(policy.allows(&current), "Disallowed update redirect target");
        let response = fetch(&current, max_bytes, deadline, progress)?;
        remaining(deadline)?;
        match response {
            Response::Body(bytes) => {
                ensure!(bytes.len() <= max_bytes, "Download exceeds size limit");
                progress(99);
                return Ok(bytes);
            }
            Response::Redirect(location) => {
                ensure!(redirects < MAX_REDIRECTS, "Too many update redirects");
                current = redirect_url(&current, &location)?;
                ensure!(policy.allows(&current), "Disallowed update redirect target");
            }
        }
    }
    unreachable!()
}

fn append_bounded(data: &mut Vec<u8>, chunk: &[u8], max_bytes: usize) -> Result<()> {
    ensure!(
        data.len()
            .checked_add(chunk.len())
            .is_some_and(|size| size <= max_bytes),
        "Download exceeds size limit"
    );
    data.try_reserve_exact(chunk.len())
        .context("Cannot allocate bounded download buffer")?;
    data.extend_from_slice(chunk);
    Ok(())
}

fn finish_body(data: Vec<u8>, expected: Option<usize>) -> Result<Response> {
    ensure!(
        expected.is_none_or(|expected| data.len() == expected),
        "Truncated or inconsistent HTTP response"
    );
    Ok(Response::Body(data))
}

#[cfg(windows)]
fn windows_once(
    url: &str,
    max_bytes: usize,
    deadline: Instant,
    progress: &dyn Fn(u8),
) -> Result<Response> {
    use std::ffi::c_void;
    use windows::{Win32::Networking::WinHttp::*, core::PCWSTR};
    struct Handle(*mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
    unsafe fn timeout(handle: *mut c_void, deadline: Instant) -> Result<()> {
        let ms = remaining(deadline)?.as_millis().clamp(1, i32::MAX as u128) as i32;
        unsafe {
            WinHttpSetTimeouts(
                handle,
                ms.min(5_000),
                ms.min(10_000),
                ms.min(15_000),
                ms.min(15_000),
            )?;
        }
        Ok(())
    }
    let parts = parse_url(url)?;
    let resource = url
        .strip_prefix("https://")
        .and_then(|rest| rest.strip_prefix(parts.host))
        .context("Invalid HTTPS download URL")?;
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<_>>();
    let agent = wide(USER_AGENT);
    let host = wide(parts.host);
    let path = wide(resource);
    let method = wide("GET");
    let headers =
        wide("Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n");
    unsafe {
        let session = WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            None,
            None,
            0,
        );
        ensure!(!session.is_null(), "WinHttpOpen failed");
        let session = Handle(session);
        timeout(session.0, deadline)?;
        let connection = WinHttpConnect(session.0, PCWSTR(host.as_ptr()), 443, 0);
        ensure!(!connection.is_null(), "WinHttpConnect failed");
        let connection = Handle(connection);
        let request = WinHttpOpenRequest(
            connection.0,
            PCWSTR(method.as_ptr()),
            PCWSTR(path.as_ptr()),
            None,
            None,
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        ensure!(!request.is_null(), "WinHttpOpenRequest failed");
        let request = Handle(request);
        WinHttpSetOption(
            Some(request.0.cast_const()),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
        )?;
        timeout(request.0, deadline)?;
        WinHttpSendRequest(
            request.0,
            Some(&headers[..headers.len() - 1]),
            None,
            0,
            0,
            0,
        )?;
        timeout(request.0, deadline)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        remaining(deadline)?;
        let mut status = 0u32;
        let mut length = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            None,
            Some((&mut status as *mut u32).cast()),
            &mut length,
            std::ptr::null_mut(),
        )?;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let mut location = vec![0u16; MAX_URL_BYTES + 1];
            let mut bytes = (location.len() * 2) as u32;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_LOCATION,
                None,
                Some(location.as_mut_ptr().cast()),
                &mut bytes,
                std::ptr::null_mut(),
            )?;
            let end = location
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(location.len());
            return Ok(Response::Redirect(
                String::from_utf16(&location[..end]).context("Invalid redirect URL encoding")?,
            ));
        }
        ensure!(status == 200, "Unexpected HTTP status {status}");
        let mut content_length = 0u32;
        let mut length = std::mem::size_of::<u32>() as u32;
        let expected = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            None,
            Some((&mut content_length as *mut u32).cast()),
            &mut length,
            std::ptr::null_mut(),
        )
        .is_ok()
        .then_some(content_length as usize);
        ensure!(
            expected.is_none_or(|size| size <= max_bytes),
            "Download exceeds size limit"
        );
        let mut data = Vec::with_capacity(expected.unwrap_or(0).min(1024 * 1024));
        let mut buffer = [0u8; CHUNK_BYTES];
        loop {
            timeout(request.0, deadline)?;
            let wanted = max_bytes
                .saturating_sub(data.len())
                .saturating_add(1)
                .min(buffer.len());
            let mut read = 0u32;
            WinHttpReadData(
                request.0,
                buffer.as_mut_ptr().cast(),
                wanted as u32,
                &mut read,
            )?;
            remaining(deadline)?;
            if read == 0 {
                break;
            }
            append_bounded(&mut data, &buffer[..read as usize], max_bytes)?;
            if let Some(size) = expected.filter(|size| *size > 0) {
                progress(((data.len() as u64 * 99) / size as u64).min(99) as u8);
            }
        }
        finish_body(data, expected)
    }
}

#[cfg(any(target_os = "linux", test))]
fn read_response<R: std::io::Read>(
    input: R,
    max_bytes: usize,
    deadline: Instant,
    mut progress: impl FnMut(u8),
) -> Result<Response> {
    use std::io::{BufRead, BufReader, Read};
    let mut reader = BufReader::new(input);
    let mut header_budget = MAX_HEADER_BYTES;
    let mut line = Vec::new();
    fn read_line<R: Read>(
        reader: &mut BufReader<R>,
        line: &mut Vec<u8>,
        budget: &mut usize,
        deadline: Instant,
    ) -> Result<String> {
        remaining(deadline)?;
        line.clear();
        let count = reader
            .by_ref()
            .take((*budget as u64) + 1)
            .read_until(b'\n', line)?;
        ensure!(count > 0, "Incomplete HTTP response headers");
        ensure!(count <= *budget, "HTTP response headers exceed size limit");
        *budget -= count;
        Ok(std::str::from_utf8(line)?.trim().to_owned())
    }
    loop {
        let status = read_line(&mut reader, &mut line, &mut header_budget, deadline)?;
        let mut words = status.split_whitespace();
        ensure!(
            matches!(
                words.next(),
                Some("HTTP/1.0" | "HTTP/1.1" | "HTTP/2" | "HTTP/3")
            ),
            "Invalid HTTP response status"
        );
        let status = words
            .next()
            .context("Missing HTTP status")?
            .parse::<u16>()?;
        let mut location: Option<String> = None;
        let mut expected: Option<usize> = None;
        let mut transfer_encoded = false;
        loop {
            let header = read_line(&mut reader, &mut line, &mut header_budget, deadline)?;
            if header.is_empty() {
                break;
            }
            let (name, value) = header
                .split_once(':')
                .context("Invalid HTTP response header")?;
            let value = value.trim();
            if name.eq_ignore_ascii_case("location") {
                ensure!(
                    location.as_deref().is_none_or(|previous| previous == value),
                    "Conflicting redirect headers"
                );
                ensure!(
                    value.len() <= MAX_URL_BYTES,
                    "Redirect URL exceeds size limit"
                );
                location = Some(value.to_owned());
            } else if name.eq_ignore_ascii_case("content-length") {
                let size = value.parse::<usize>().context("Invalid content length")?;
                ensure!(
                    expected.is_none_or(|previous| previous == size),
                    "Conflicting content lengths"
                );
                expected = Some(size);
            } else if name.eq_ignore_ascii_case("transfer-encoding") {
                transfer_encoded = true;
            }
        }
        if (100..200).contains(&status) {
            continue;
        }
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Ok(Response::Redirect(
                location.context("Redirect location missing")?,
            ));
        }
        ensure!(status == 200, "Unexpected HTTP status {status}");
        ensure!(
            !transfer_encoded || expected.is_none(),
            "Ambiguous HTTP response framing"
        );
        ensure!(
            expected.is_none_or(|size| size <= max_bytes),
            "Download exceeds size limit"
        );
        let mut data = Vec::with_capacity(expected.unwrap_or(0).min(1024 * 1024));
        let mut buffer = [0u8; CHUNK_BYTES];
        let mut last_progress = 0;
        loop {
            remaining(deadline)?;
            let wanted = max_bytes
                .saturating_sub(data.len())
                .saturating_add(1)
                .min(buffer.len());
            let read = reader.read(&mut buffer[..wanted])?;
            remaining(deadline)?;
            if read == 0 {
                break;
            }
            append_bounded(&mut data, &buffer[..read], max_bytes)?;
            if let Some(size) = expected.filter(|size| *size > 0) {
                let value = ((data.len() as u64 * 99) / size as u64).min(99) as u8;
                if value != last_progress {
                    progress(value);
                    last_progress = value;
                }
            }
        }
        return finish_body(data, expected);
    }
}

#[cfg(target_os = "linux")]
fn linux_once(
    url: &str,
    max_bytes: usize,
    deadline: Instant,
    progress: &dyn Fn(u8),
) -> Result<Response> {
    use std::process::{Command, Stdio};
    let seconds = format!("{:.3}", remaining(deadline)?.as_secs_f64().max(0.001));
    let curl = Command::new("curl")
        .args([
            "-q",
            "--silent",
            "--show-error",
            "--include",
            "--suppress-connect-headers",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "0",
            "--connect-timeout",
            "10",
            "--max-time",
            &seconds,
            "--user-agent",
            USER_AGENT,
            "--header",
            "Accept: application/vnd.github+json",
            "--header",
            "X-GitHub-Api-Version: 2022-11-28",
            "--url",
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let child = match curl {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            use std::os::unix::process::CommandExt;
            let mut command = Command::new("wget");
            command
                .args([
                    "--no-config",
                    "--quiet",
                    "--server-response",
                    "--output-document=-",
                    "--max-redirect=0",
                    "--https-only",
                    "--tries=1",
                    "--timeout=10",
                    "--user-agent",
                    USER_AGENT,
                    "--header",
                    "Accept: application/vnd.github+json",
                    "--",
                    url,
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            // SAFETY: dup2 is async-signal-safe. It merges only this child's stderr into
            // its piped stdout so GNU wget response headers share the bounded reader.
            unsafe {
                command.pre_exec(|| {
                    if libc::dup2(libc::STDOUT_FILENO, libc::STDERR_FILENO) == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            command
                .spawn()
                .context("Neither curl nor GNU wget is available")?
        }
        Err(error) => return Err(error).context("Cannot start update HTTP transport"),
    };
    read_child_response(child, max_bytes, deadline, progress)
}

#[cfg(target_os = "linux")]
fn read_child_response(
    child: std::process::Child,
    max_bytes: usize,
    deadline: Instant,
    progress: &dyn Fn(u8),
) -> Result<Response> {
    use std::sync::mpsc;
    struct ChildGuard(std::process::Child, bool);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if !self.1 {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }
    enum Event {
        Progress(u8),
        Finished(Result<Response>),
    }
    let mut child = ChildGuard(child, false);
    let output = child
        .0
        .stdout
        .take()
        .context("HTTP transport has no output pipe")?;
    let (sender, receiver) = mpsc::sync_channel(2);
    let worker = std::thread::Builder::new()
        .name("update-http-body".into())
        .spawn(move || {
            let response = read_response(output, max_bytes, deadline, |value| {
                let _ = sender.send(Event::Progress(value));
            });
            let _ = sender.send(Event::Finished(response));
        })?;
    let response = (|| -> Result<Response> {
        loop {
            match receiver.recv_timeout(remaining(deadline)?) {
                Ok(Event::Progress(value)) => progress(value),
                Ok(Event::Finished(response)) => return response,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    anyhow::bail!("Update request exceeded its total timeout")
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    anyhow::bail!("HTTP response worker stopped")
                }
            }
        }
    })();
    drop(receiver);
    let result = match response {
        Ok(Response::Body(bytes)) => {
            loop {
                if let Some(status) = child.0.try_wait()? {
                    child.1 = true;
                    ensure!(status.success(), "Update HTTP transport failed");
                    break;
                }
                if remaining(deadline).is_err() {
                    let _ = child.0.kill();
                    let _ = child.0.wait();
                    child.1 = true;
                    let _ = worker.join();
                    anyhow::bail!("Update request exceeded its total timeout");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(Response::Body(bytes))
        }
        result => {
            let _ = child.0.kill();
            let _ = child.0.wait();
            child.1 = true;
            result
        }
    };
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("HTTP response worker panicked"))?;
    result
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
