use super::*;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

fn manifest(version: &str, url: &str) -> String {
    let asset = serde_json::json!({"url":url,"signature":"fixture"});
    serde_json::json!({
        "version":version, "notes":"test", "pub_date":"2026-12-20T10:00:00Z",
        "platforms":{"windows-x86_64":asset,"windows-x86_64-nsis":asset}
    })
    .to_string()
}

async fn serve(response: String) -> (String, Arc<AtomicUsize>) {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = socket.accept().await {
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let Ok(byte) = stream.read_u8().await else {
                    return;
                };
                request.push(byte);
            }
            count.fetch_add(1, Ordering::SeqCst);
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });
    (url, hits)
}

fn ok(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[test]
fn stable_only_ignore_threshold_and_platform_validation() {
    let read = |v: &str, url: &str| {
        parse_manifest(
            manifest(v, url).as_bytes(),
            &Version::parse("2.1.0-beta.3").unwrap(),
            AppUpdateSource::GitHub,
        )
    };
    let url = "https://github.com/fixture.exe";
    for version in ["2.0.2", "2.1.0-beta.4", "2.2.0-beta.1", "2.2.0+build"] {
        assert!(read(version, url).unwrap().is_none());
    }
    assert_eq!(read("v2.1.0", url).unwrap().unwrap().info.version, "2.1.0");
    assert!(ignored("2.2.0", Some("2.3.0")));
    assert!(ignored("2.2.0", Some("v2.2.0")));
    assert!(!ignored("2.3.1", Some("2.3.0")));
    for bad in [
        "file:///C:/foo",
        "http://example.org/",
        "https://user:secret@example.org/",
    ] {
        assert!(read("2.2.0", bad).is_err());
    }
    let mut doc: serde_json::Value = serde_json::from_str(&manifest("2.3.0", url)).unwrap();
    doc["platforms"]["windows-x86_64"]["signature"] = "conflict".into();
    assert!(parse_manifest(
        doc.to_string().as_bytes(),
        &Version::new(2, 1, 0),
        AppUpdateSource::Mirror
    )
    .is_err());
}

#[tokio::test]
async fn native_fallback_uses_selected_offer_and_rejects_unsigned_bytes() {
    let (package, downloads) = serve(ok("package")).await;
    let (primary, _) = serve(ok("invalid json")).await;
    let (mirror, hits) = serve(ok(&manifest("9.9.9", &package))).await;
    let http = client(None).await.unwrap();
    let (current, _) = serve(ok(&manifest("2.1.0", &package))).await;
    assert!(
        select_source(&http, UpdateSourcePreference::Auto, &current, &mirror)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        select_source(&http, UpdateSourcePreference::GitHub, &primary, &mirror)
            .await
            .is_err()
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    let offer = select_source(&http, UpdateSourcePreference::Auto, &primary, &mirror)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(offer.info.source, AppUpdateSource::Mirror);
    assert_eq!(downloads.load(Ordering::SeqCst), 0);
    let mut last = None;
    let result = fetch_verified(&http, &offer.artifact, |n, total| last = Some((n, total))).await;
    assert!(matches!(result,Err(error) if error.contains("签名")));
    assert_eq!(last, Some((7, Some(7))));
}

#[tokio::test]
async fn size_bound_applies_to_headers_streamed_bytes_and_truncated_responses() {
    let http = client(None).await.unwrap();
    for response in [
        ok("12345"),
        ok(""),
        "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n12345".into(),
        "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n12".into(),
    ] {
        let (url, _) = serve(response).await;
        let response = get(&http, &url, CHECK_TIMEOUT).await.unwrap();
        assert!(read_limited(response, 4, |_, _| {}).await.is_err());
    }
}

#[tokio::test]
async fn download_uses_fresh_proxy_and_errors_do_not_expose_credentials() {
    let (first, a) = serve(ok(&manifest("9.9.9", "http://127.0.0.1:1/package"))).await;
    let (second,b)=serve("HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()).await;
    let make = |url: String| parse_proxy(&url.replace("://", "://user:private@")).unwrap();
    let check = client(make(first)).await.unwrap();
    let offer = check_at(&check, "http://127.0.0.1:1/feed", AppUpdateSource::GitHub)
        .await
        .unwrap()
        .unwrap();
    let download = client(make(second)).await.unwrap();
    let result = fetch_verified(&download, &offer.artifact, |_, _| {}).await;
    assert!(matches!(result,Err(error) if !error.contains("private") && error.contains("代理")));
    assert_eq!((a.load(Ordering::SeqCst), b.load(Ordering::SeqCst)), (1, 1));
    assert_eq!(
        parse_proxy("socks5://127.0.0.1:1080")
            .unwrap()
            .unwrap()
            .scheme(),
        "socks5h"
    );
}

#[tokio::test]
async fn isolated_host_refuses_even_manual_requests() {
    let data = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let host = NativeHost::from_services(crate::services::RuntimeServices::new(data.clone()));
    for auto in [false, true] {
        assert!(matches!(host.check_update(auto).await,Err(e) if e==UNAVAILABLE));
    }
    drop(host);
    if data.exists() {
        std::fs::remove_dir_all(data).unwrap();
    }
}
