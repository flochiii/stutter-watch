use super::*;
use std::io::Cursor;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}
const ASSET: &str =
    "https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/SHA256SUMS.txt";
const CDN: &str = "https://release-assets.githubusercontent.com/github-production-release-asset/123/uuid?token=a%2Fb";

#[test]
fn request_roles_reject_cross_repository_urls_and_initial_cdns() {
    assert!(Policy::initial(super::super::super::RELEASES_API_URL).is_ok());
    assert!(Policy::initial(ASSET).is_ok());
    for url in [
        CDN,
        "https://github.com/another/project/releases/download/v0.7.0/SHA256SUMS.txt",
        "https://api.github.com/repos/another/project/releases/latest",
        "https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/../config.toml",
        "https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/%2e%2e",
        "https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/SHA256SUMS.txt#ignored",
        "https://github.com:443/flochiii/stutter-watch/releases/download/v0.7.0/SHA256SUMS.txt",
        "https://github.com@evil.example/flochiii/stutter-watch/releases/download/v0.7.0/SHA256SUMS.txt",
        "https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/SHA256SUMS.txt?x=%0a",
    ] {
        assert!(Policy::initial(url).is_err(), "{url}");
    }
    assert!(is_release_asset_url(ASSET, "v0.7.0", "SHA256SUMS.txt"));
    assert!(!is_release_asset_url(ASSET, "v0.7.1", "SHA256SUMS.txt"));
    assert!(!is_release_asset_url(ASSET, "v0.7.0", "../SHA256SUMS.txt"));
    assert!(is_release_page_url(
        "https://github.com/flochiii/stutter-watch/releases/latest"
    ));
    assert!(!is_release_page_url(
        "https://github.com/another/project/releases/latest"
    ));
}

#[test]
fn every_redirect_is_checked_before_the_next_transport_call() {
    for location in [
        "http://release-assets.githubusercontent.com/github-production-release-asset/123/uuid",
        "https://evil.example/download",
        "https://github.com/another/project/releases/download/v0.7.0/x",
        "https://release-assets.githubusercontent.com/unrelated/uuid",
        "//evil.example/file",
        "file:///etc/passwd",
    ] {
        let mut calls = 0;
        let error = get_with(ASSET, 10, deadline(), &|_| {}, |_, _, _, _| {
            calls += 1;
            Ok(Response::Redirect(location.into()))
        })
        .expect_err("redirect rejected");
        assert_eq!(calls, 1, "{location}: {error}");
    }
    let mut urls = Vec::new();
    let bytes = get_with(ASSET, 10, deadline(), &|_| {}, |url, _, _, _| {
        urls.push(url.to_owned());
        if url == ASSET {
            Ok(Response::Redirect(CDN.into()))
        } else {
            Ok(Response::Body(b"valid".to_vec()))
        }
    })
    .unwrap();
    assert_eq!(bytes, b"valid");
    assert_eq!(urls, vec![ASSET, CDN]);
}

#[test]
fn metadata_cannot_redirect_to_assets_and_redirects_have_a_finite_budget() {
    let api = super::super::super::RELEASES_API_URL;
    let mut calls = 0;
    assert!(
        get_with(api, 10, deadline(), &|_| {}, |_, _, _, _| {
            calls += 1;
            Ok(Response::Redirect(CDN.into()))
        })
        .is_err()
    );
    assert_eq!(calls, 1);
    calls = 0;
    assert!(
        get_with(ASSET, 10, deadline(), &|_| {}, |_, _, _, _| {
            calls += 1;
            Ok(Response::Redirect(CDN.into()))
        })
        .is_err()
    );
    assert_eq!(calls, MAX_REDIRECTS + 1);
}

#[test]
fn stream_limits_cover_declared_and_undeclared_bodies_and_truncation() {
    for fixture in [
        "HTTP/1.1 200 OK\r\nContent-Length: 1000000000\r\n\r\n",
        "HTTP/1.1 200 OK\r\n\r\n12345",
        "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n123",
        "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n12345",
        "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nContent-Length: 4\r\n\r\n123",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 4\r\n\r\n1234",
        "HTTP/1.1 302 Found\r\n\r\n",
    ] {
        assert!(
            read_response(Cursor::new(fixture), 4, deadline(), |_| {}).is_err(),
            "{fixture:?}"
        );
    }
    let Response::Body(bytes) = read_response(
        Cursor::new("HTTP/2 200\r\nContent-Length: 4\r\n\r\n1234"),
        4,
        deadline(),
        |_| {},
    )
    .unwrap() else {
        panic!()
    };
    assert_eq!(bytes, b"1234");
    let Response::Body(bytes) = read_response(
        Cursor::new("  HTTP/1.1 200 OK\r\n  Content-Length: 0\r\n\r\n"),
        0,
        deadline(),
        |_| {},
    )
    .unwrap() else {
        panic!()
    };
    assert!(bytes.is_empty());
}

#[test]
fn header_size_and_total_deadline_are_bounded() {
    let oversized = format!(
        "HTTP/1.1 200 OK\r\nX-Long: {}\r\n\r\n",
        "x".repeat(MAX_HEADER_BYTES)
    );
    assert!(read_response(Cursor::new(oversized), 10, deadline(), |_| {}).is_err());
    let expired = Instant::now() - Duration::from_millis(1);
    assert!(
        get_with(ASSET, 10, expired, &|_| {}, |_, _, _, _| panic!(
            "must not start expired request"
        ))
        .is_err()
    );
    assert!(read_response(Cursor::new("HTTP/1.1 200 OK\r\n\r\n"), 0, expired, |_| {}).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn oversized_child_response_is_cancelled_and_reaped() {
    use std::process::{Command, Stdio};
    let child = Command::new("sh")
        .args([
            "-c",
            "printf 'HTTP/1.1 200 OK\\r\\n\\r\\n'; while :; do printf 1234567890; done",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id() as i32;
    assert!(read_child_response(child, 4096, deadline(), &|_| {}).is_err());
    let mut status = 0;
    assert_eq!(
        unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
        -1
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn stalled_child_response_obeys_total_timeout_and_is_reaped() {
    use std::process::{Command, Stdio};
    let child = Command::new("sh")
        .args(["-c", "exec sleep 30"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id() as i32;
    let started = Instant::now();
    assert!(read_child_response(child, 10, started + Duration::from_millis(50), &|_| {}).is_err());
    assert!(started.elapsed() < Duration::from_secs(2));
    let mut status = 0;
    assert_eq!(
        unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
        -1
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
}
