use super::*;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread::{self, JoinHandle},
    time::Duration,
};

const USER_ID: &str = "11111111111111111111111111111111";
const UPLOAD_ID: &str = "22222222222222222222222222222222";
const SHARE_ID: &str = "33333333333333333333333333333333";
const BEARER: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SECRET: &str = "sssssssssssssssssssssssssssssssssssssssssss";
// A valid 1×1 RGB PNG used to verify exact bytes on both sides of the API.
const IMAGE: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x10, 0x32, 0x09, 0x03,
    0x00, 0x00, 0xf8, 0x00, 0x9d, 0xcc, 0x6a, 0x21, 0x78, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];
const DATE: &str = "2026-11-29T12:00:00Z";

struct Request {
    start: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl Request {
    fn read(stream: &std::net::TcpStream) -> Self {
        let mut reader = BufReader::new(stream);
        let mut start = String::new();
        reader.read_line(&mut start).unwrap();
        let mut headers = HashMap::new();
        loop {
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
        }
        let mut body = vec![
            0;
            headers
                .get("content-length")
                .map_or(0, |v| v.parse().unwrap())
        ];
        reader.read_exact(&mut body).unwrap();
        Self {
            start: start.trim_end().into(),
            headers,
            body,
        }
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    fn assert_bearer(&self) {
        assert_eq!(self.headers["authorization"], format!("Bearer {BEARER}"));
    }
}

struct Reply {
    status: u16,
    body: String,
    location: Option<String>,
}

impl Reply {
    fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            body: body.to_string(),
            location: None,
        }
    }

    fn empty(status: u16) -> Self {
        Self {
            status,
            body: String::new(),
            location: None,
        }
    }
}

fn local_server<T: Into<Option<Reply>>>(
    requests: usize,
    mut serve: impl FnMut(usize, Request) -> T + Send + 'static,
) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let thread = thread::spawn(move || {
        for i in 0..requests {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(e) => panic!("test server expected request {i}: {e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let Some(reply) = serve(i, Request::read(&stream)).into() else {
                continue;
            };
            write!(stream, "HTTP/1.1 {} Response\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n", reply.status, reply.body.len()).unwrap();
            if let Some(location) = reply.location {
                write!(stream, "Location: {location}\r\n").unwrap();
            }
            write!(stream, "\r\n{}", reply.body).unwrap();
        }
    });
    (origin, thread)
}

fn capabilities() -> Value {
    json!({
        "api_version": 1,
        "auth": { "scheme": "Bearer", "registration": true, "token_ttl_seconds": 2592000 },
        "uploads": {
            "transport": "multipart", "field": "file", "idempotency_key_required": true,
            "mime_types": ["image/png", "image/jpeg", "image/webp"], "max_bytes": 10485760,
            "max_width": 8192, "max_height": 8192, "max_pixels": 24000000
        },
        "shares": { "secret_links": true, "revocable": true, "browser_download": true }
    })
}

fn access() -> Value {
    json!({"access_token": BEARER, "token_type": "Bearer", "expires_at": DATE,
        "user": {"id": USER_ID, "email": "test@example.invalid"}})
}

fn receipt() -> Value {
    json!({"id": UPLOAD_ID, "mime_type": "image/png", "size_bytes": IMAGE.len(), "width": 1,
        "height": 1, "created_at": DATE})
}

fn share() -> Value {
    json!({"id": SHARE_ID, "upload_id": UPLOAD_ID, "token": SECRET,
        "url": format!("/s/{SECRET}"), "download_url": format!("/s/{SECRET}/download")})
}

#[test]
fn desktop_origins_require_https_and_http_requires_explicit_loopback() {
    assert!(CloudClient::new("https://example.invalid:8443/").is_ok());
    assert!(CloudClient::new("http://127.0.0.1:8080").is_err());
    for url in [
        "http://127.0.0.1:8080",
        "http://[::1]:8080",
        "http://localhost:8080",
    ] {
        assert!(CloudClient::new_allow_loopback_http(url).is_ok());
    }
    for url in [
        "http://192.168.0.1:8080",
        "http://localhost.example.invalid",
        "http://127.0.0.1.nip.io",
        "file:///tmp/shotbeam",
        "https:example.invalid",
        "https://example.invalid/subpath",
        "https://example.invalid/subpath/..",
        "https://user:password@example.invalid",
        "https://@example.invalid",
        "https://example.invalid/?",
        "https://example.invalid/#",
        "https://example.invalid\\",
        " https://example.invalid",
        "https://exam\tple.invalid",
    ] {
        assert!(
            matches!(
                CloudClient::new_allow_loopback_http(url),
                Err(CloudError::InvalidOrigin)
            ),
            "{url}"
        );
    }
}

#[tokio::test]
async fn probes_registers_logs_in_and_reports_memory_only_for_loopback() {
    let (origin, server) = local_server(3, |i, req| {
        assert!(!req.headers.contains_key("authorization"));
        match i {
            0 => {
                assert_eq!(req.start, "GET /api/v1/capabilities HTTP/1.1");
                Reply::json(200, capabilities())
            }
            1 | 2 => {
                let route = if i == 1 { "register" } else { "login" };
                assert_eq!(req.start, format!("POST /api/v1/auth/{route} HTTP/1.1"));
                assert_eq!(req.headers["content-type"], "application/json");
                assert_eq!(
                    req.json(),
                    json!({"email":"test@example.invalid", "password":"fixture-password"})
                );
                Reply::json(if i == 1 { 201 } else { 200 }, access())
            }
            _ => unreachable!(),
        }
    });
    let client = CloudClient::new_allow_loopback_http(&origin).unwrap();
    assert!(!client.has_token().await.unwrap());
    let info = client.probe_capabilities().await.unwrap();
    assert_eq!(info.api_version, 1);
    assert_eq!(info.uploads.max_bytes, 10485760);
    let session = client
        .register("test@example.invalid", "fixture-password")
        .await
        .unwrap();
    assert_eq!(session.user.id, USER_ID);
    assert_eq!(session.expires_at, DATE);
    assert_eq!(session.token_persistence, TokenPersistence::MemoryOnly);
    assert!(client.has_token().await.unwrap());
    let session = client
        .login("test@example.invalid", "fixture-password")
        .await
        .unwrap();
    assert!(!format!("{session:?}").contains(BEARER));
    assert!(
        !CloudClient::new_allow_loopback_http(&origin)
            .unwrap()
            .has_token()
            .await
            .unwrap()
    );
    client.clear_token().await.unwrap();
    assert!(matches!(
        client.create_share(UPLOAD_ID).await,
        Err(CloudError::MissingToken)
    ));
    server.join().unwrap();
}

#[tokio::test]
async fn uploads_bytes_with_caller_key_then_mints_and_revokes_share() {
    let (origin, server) = local_server(5, |i, req| match i {
        0 => Reply::json(200, access()),
        1 | 2 => {
            req.assert_bearer();
            assert_eq!(req.start, "POST /api/v1/uploads HTTP/1.1");
            assert_eq!(req.headers["idempotency-key"], "Retry_same-key.1~");
            let boundary = req.headers["content-type"]
                .strip_prefix("multipart/form-data; boundary=")
                .unwrap();
            let mut expected = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"image\"\r\nContent-Type: application/octet-stream\r\n\r\n").into_bytes();
            // Header names on multipart parts are case-insensitive.
            let header_end = expected.len();
            expected[..header_end].make_ascii_lowercase();
            expected.extend_from_slice(IMAGE);
            expected.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
            let mut body = req.body;
            body[..header_end].make_ascii_lowercase();
            assert_eq!(body, expected);
            Reply::json(if i == 1 { 201 } else { 200 }, receipt())
        }
        3 => {
            req.assert_bearer();
            assert_eq!(req.start, "POST /api/v1/shares HTTP/1.1");
            assert_eq!(req.json(), json!({"upload_id": UPLOAD_ID}));
            Reply::json(201, share())
        }
        4 => {
            req.assert_bearer();
            assert_eq!(
                req.start,
                format!("DELETE /api/v1/shares/{SHARE_ID} HTTP/1.1")
            );
            Reply::empty(204)
        }
        _ => unreachable!(),
    });
    let client = CloudClient::new_allow_loopback_http(&origin).unwrap();
    client
        .login("test@example.invalid", "fixture-password")
        .await
        .unwrap();
    let first = client
        .upload(IMAGE.to_vec(), "Retry_same-key.1~")
        .await
        .unwrap();
    let replay = client
        .upload(IMAGE.to_vec(), "Retry_same-key.1~")
        .await
        .unwrap();
    assert_eq!(first, replay);
    assert_eq!(first.id, UPLOAD_ID);
    let share = client.create_share(&first.id).await.unwrap();
    assert_eq!(share.id, SHARE_ID);
    assert_eq!(share.upload_id, UPLOAD_ID);
    assert_eq!(share.url, format!("{origin}/s/{SECRET}"));
    assert_eq!(share.download_url, format!("{origin}/s/{SECRET}/download"));
    assert!(!format!("{share:?}").contains(SECRET));
    client.revoke_share(&share.id).await.unwrap();
    server.join().unwrap();
}

#[tokio::test]
async fn retry_after_cancelling_a_committed_upload_uses_the_same_key() {
    let key = "cancelled-upload-key";
    let (committed, received) = tokio::sync::oneshot::channel();
    let (release, wait_for_abort) = std::sync::mpsc::channel();
    let mut committed = Some(committed);
    let (origin, server) = local_server(3, move |i, req| {
        if i == 0 {
            return Some(Reply::json(200, access()));
        }
        req.assert_bearer();
        assert_eq!(req.start, "POST /api/v1/uploads HTTP/1.1");
        assert_eq!(req.headers["idempotency-key"], key);
        assert!(req.body.windows(IMAGE.len()).any(|bytes| bytes == IMAGE));
        if let Some(committed) = committed.take() {
            committed.send(()).unwrap();
            wait_for_abort.recv_timeout(Duration::from_secs(5)).unwrap();
            return None;
        }
        Some(Reply::json(200, receipt()))
    });
    let client = std::sync::Arc::new(CloudClient::new_allow_loopback_http(&origin).unwrap());
    client
        .login("test@example.invalid", "fixture-password")
        .await
        .unwrap();
    let upload = {
        let client = client.clone();
        tokio::spawn(async move { client.upload(IMAGE.to_vec(), key).await })
    };
    received.await.unwrap();
    upload.abort_handle().abort();
    assert!(upload.await.unwrap_err().is_cancelled());
    release.send(()).unwrap();
    assert_eq!(
        client.upload(IMAGE.to_vec(), key).await.unwrap().id,
        UPLOAD_ID
    );
    server.join().unwrap();
}

#[tokio::test]
async fn share_options_must_be_confirmed_by_the_server() {
    let expiry = "2027-11-29T12:00:00Z";
    let password = "fixture-share-password";
    let (origin, server) = local_server(4, move |i, req| {
        if i == 0 {
            let mut result = capabilities();
            result["shares"]["expiry"] = json!(true);
            result["shares"]["password_protection"] = json!(true);
            return Reply::json(200, result);
        }
        if i == 1 {
            return Reply::json(200, access());
        }
        req.assert_bearer();
        assert_eq!(
            req.json(),
            json!({"upload_id": UPLOAD_ID, "expires_at": expiry, "password": password})
        );
        let mut result = share();
        result["expires_at"] = json!(expiry);
        if i == 3 {
            result["password_protected"] = json!(true);
        }
        Reply::json(201, result)
    });
    let client = CloudClient::new_allow_loopback_http(&origin).unwrap();
    let info = client.probe_capabilities().await.unwrap();
    assert!(info.shares.expiry && info.shares.password_protection);
    client
        .login("test@example.invalid", "fixture-password")
        .await
        .unwrap();
    let options = || ShareOptions {
        expires_at: Some(expiry),
        password: Some(password),
    };
    assert!(matches!(
        client.create_share_with_options(UPLOAD_ID, options()).await,
        Err(CloudError::InvalidResponse)
    ));
    let share = client
        .create_share_with_options(UPLOAD_ID, options())
        .await
        .unwrap();
    assert_eq!(share.expires_at.as_deref(), Some(expiry));
    assert!(share.password_protected);
    assert!(!serde_json::to_string(&share).unwrap().contains(password));
    server.join().unwrap();
}

#[tokio::test]
async fn comparison_shares_require_the_requested_source_order_and_canonical_path() {
    const RIGHT: &str = "44444444444444444444444444444444";
    let (origin, server) = local_server(6, |i, req| {
        if i == 0 {
            let mut result = capabilities();
            result["shares"]["comparison"] = json!(true);
            return Reply::json(200, result);
        }
        if i == 1 {
            return Reply::json(200, access());
        }
        req.assert_bearer();
        assert_eq!(req.start, "POST /api/v1/shares HTTP/1.1");
        assert_eq!(
            req.json(),
            json!({
                "kind": "comparison", "left_upload_id": UPLOAD_ID, "right_upload_id": RIGHT,
                "expires_at": DATE, "password": "fixture-share-password"
            })
        );
        let mut result = json!({
            "kind": "comparison", "id": SHARE_ID, "token": SECRET,
            "left_upload_id": UPLOAD_ID, "right_upload_id": RIGHT,
            "url": format!("/s/{SECRET}"), "expires_at": DATE, "password_protected": true
        });
        match i {
            2 => {
                result["left_upload_id"] = json!(RIGHT);
                result["right_upload_id"] = json!(UPLOAD_ID);
            }
            3 => result["url"] = json!(format!("https://other.invalid/s/{SECRET}")),
            4 => result["kind"] = json!("single"),
            _ => (),
        }
        Reply::json(201, result)
    });
    let client = CloudClient::new_allow_loopback_http(&origin).unwrap();
    assert!(client.probe_capabilities().await.unwrap().shares.comparison);
    client
        .login("test@example.invalid", "fixture-password")
        .await
        .unwrap();
    let options = || ShareOptions {
        expires_at: Some(DATE),
        password: Some("fixture-share-password"),
    };
    assert!(matches!(
        client
            .create_comparison_share(UPLOAD_ID, UPLOAD_ID, options())
            .await,
        Err(CloudError::InvalidResourceId)
    ));
    for _ in 0..3 {
        assert!(matches!(
            client
                .create_comparison_share(UPLOAD_ID, RIGHT, options())
                .await,
            Err(CloudError::InvalidResponse)
        ));
    }
    let share = client
        .create_comparison_share(UPLOAD_ID, RIGHT, options())
        .await
        .unwrap();
    assert_eq!(share.url, format!("{origin}/s/{SECRET}"));
    assert_eq!(share.id, SHARE_ID);
    assert!(share.password_protected);
    server.join().unwrap();
}

#[test]
fn clipboard_accepts_only_the_configured_origins_share_page() {
    let client = CloudClient::new("https://example.invalid:8443/").unwrap();
    let url = format!("https://example.invalid:8443/s/{SECRET}");
    assert!(client.validate_share_url(&url).is_ok());
    for invalid in [
        format!("{url}/download"),
        format!("{url}?password=secret"),
        format!("{url}\n"),
        format!("http://example.invalid:8443/s/{SECRET}"),
        format!("https://example.invalid/s/{SECRET}"),
        format!("https://example.invalid:8443@other.invalid/s/{SECRET}"),
    ] {
        assert!(matches!(
            client.validate_share_url(&invalid),
            Err(CloudError::InvalidShareUrl)
        ));
    }
}

#[tokio::test]
async fn reports_stable_errors_without_exposing_untrusted_messages() {
    let (origin, server) = local_server(4, |i, _| match i {
        0 => Reply::json(200, access()),
        1 => Reply::json(
            409,
            json!({"error": {"code": "idempotency_conflict", "message": BEARER}}),
        ),
        2 => Reply::json(
            401,
            json!({"error": {"code": "invalid_token", "message": BEARER}}),
        ),
        3 => Reply::json(
            500,
            json!({"error": {"code": BEARER, "message": "unsafe response"}}),
        ),
        _ => unreachable!(),
    });
    let client = CloudClient::new_allow_loopback_http(&origin).unwrap();
    client
        .login("test@example.invalid", "fixture-password")
        .await
        .unwrap();
    let err = client
        .upload(IMAGE.to_vec(), "duplicate")
        .await
        .unwrap_err();
    assert!(
        matches!(&err, CloudError::Api { status: 409, code: Some(code) } if code == "idempotency_conflict")
    );
    assert!(!format!("{err:?} {err}").contains(BEARER));
    let err = client.revoke_share(SHARE_ID).await.unwrap_err();
    assert!(
        matches!(err, CloudError::Api { status: 401, code: Some(code) } if code == "invalid_token")
    );
    let err = client.probe_capabilities().await.unwrap_err();
    assert!(matches!(
        err,
        CloudError::Api {
            status: 500,
            code: None
        }
    ));
    server.join().unwrap();
}

#[tokio::test]
async fn rejects_inputs_that_do_not_match_resource_or_idempotency_grammar() {
    let client = CloudClient::new_allow_loopback_http("http://127.0.0.1:1").unwrap();
    for key in ["", "abc/def", "abc\r\nOther: h", &"x".repeat(129)] {
        assert!(matches!(
            client.upload(IMAGE.to_vec(), key).await,
            Err(CloudError::InvalidIdempotencyKey)
        ));
    }
    assert!(matches!(
        client.revoke_share(SECRET).await,
        Err(CloudError::InvalidResourceId)
    ));
    assert!(matches!(
        client.create_share("../capabilities").await,
        Err(CloudError::InvalidResourceId)
    ));
}

#[tokio::test]
async fn rejects_share_urls_outside_exact_routes_and_secret() {
    let (origin, server) = local_server(8, |i, _| {
        if i == 0 {
            return Reply::json(200, access());
        }
        let mut data = share();
        match i {
            1 => data["url"] = json!(format!("https://example.invalid/s/{SECRET}")),
            2 => data["url"] = json!(format!("//example.invalid/s/{SECRET}")),
            3 => data["url"] = json!(format!("/s/{SECRET}?send=1")),
            4 => data["url"] = json!(format!("/s/{BEARER}")),
            5 => data["download_url"] = json!(format!("/another-route/{SECRET}/download")),
            6 => data["download_url"] = json!(format!("/s/{SECRET}/download#x")),
            7 => data["upload_id"] = json!(USER_ID),
            _ => unreachable!(),
        }
        Reply::json(201, data)
    });
    let client = CloudClient::new_allow_loopback_http(&origin).unwrap();
    client
        .login("test@example.invalid", "fixture-password")
        .await
        .unwrap();
    for _ in 0..7 {
        let err = client.create_share(UPLOAD_ID).await.unwrap_err();
        assert!(matches!(err, CloudError::InvalidResponse));
        assert!(!format!("{err:?} {err}").contains(SECRET));
    }
    server.join().unwrap();
}

#[tokio::test]
async fn blocks_redirects_for_passwords_and_bearer_requests() {
    let sink = TcpListener::bind("127.0.0.1:0").unwrap();
    let redirect = format!("http://{}/sink", sink.local_addr().unwrap());
    let (origin, server) = local_server(3, move |i, req| {
        if i == 0 {
            return Reply::json(200, access());
        }
        if i == 1 {
            assert_eq!(req.start, "POST /api/v1/auth/register HTTP/1.1");
            assert!(!req.headers.contains_key("authorization"));
        } else {
            req.assert_bearer();
            assert_eq!(
                req.start,
                format!("DELETE /api/v1/shares/{SHARE_ID} HTTP/1.1")
            );
        }
        Reply {
            status: 307,
            body: String::new(),
            location: Some(redirect.clone()),
        }
    });
    let client = CloudClient::new_allow_loopback_http(&origin).unwrap();
    client
        .login("test@example.invalid", "fixture-password")
        .await
        .unwrap();
    assert!(matches!(
        client
            .register("test@example.invalid", "fixture-password")
            .await,
        Err(CloudError::Redirect { status: 307 })
    ));
    assert!(matches!(
        client.revoke_share(SHARE_ID).await,
        Err(CloudError::Redirect { status: 307 })
    ));
    sink.set_nonblocking(true).unwrap();
    assert!(matches!(sink.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    server.join().unwrap();
}

#[tokio::test]
async fn rejects_incompatible_capabilities_and_malformed_bearer_tokens() {
    let (origin, server) = local_server(2, |i, _| {
        if i == 0 {
            let mut info = capabilities();
            info["api_version"] = json!(2);
            Reply::json(200, info)
        } else {
            let mut result = access();
            result["access_token"] = json!("short");
            Reply::json(200, result)
        }
    });
    let client = CloudClient::new_allow_loopback_http(&origin).unwrap();
    assert!(matches!(
        client.probe_capabilities().await,
        Err(CloudError::IncompatibleCapabilities)
    ));
    assert!(matches!(
        client
            .login("test@example.invalid", "fixture-password")
            .await,
        Err(CloudError::InvalidResponse)
    ));
    assert!(!client.has_token().await.unwrap());
    server.join().unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PHP API instance on IPv4 loopback"]
async fn php_api_round_trip() {
    let port: u16 = std::env::var("SHOTBEAM_CLOUD_TEST_PORT")
        .expect("set SHOTBEAM_CLOUD_TEST_PORT for the disposable PHP server")
        .parse()
        .unwrap();
    let client = CloudClient::new_allow_loopback_http(&format!("http://127.0.0.1:{port}")).unwrap();
    assert_eq!(client.probe_capabilities().await.unwrap().api_version, 1);

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let email = format!("cloud-test-{nonce}@example.test");
    let password = format!("fixture-{nonce}");
    let registration = client.register(&email, &password).await.unwrap();
    assert_eq!(
        client.login(&email, &password).await.unwrap().user.id,
        registration.user.id
    );
    let key = format!("php-test-{nonce}");
    let upload = client.upload(IMAGE.to_vec(), &key).await.unwrap();
    assert_eq!(upload.mime_type, "image/png");
    assert_eq!(upload.size_bytes, IMAGE.len() as u64);
    assert_eq!((upload.width, upload.height), (1, 1));
    assert_eq!(client.upload(IMAGE.to_vec(), &key).await.unwrap(), upload);
    let share = client.create_share(&upload.id).await.unwrap();
    let download = client.http.get(&share.download_url).send().await.unwrap();
    assert_eq!(download.status(), StatusCode::OK);
    assert_eq!(&download.bytes().await.unwrap()[..], IMAGE);
    client.revoke_share(&share.id).await.unwrap();
    let download = client.http.get(&share.download_url).send().await.unwrap();
    assert_eq!(download.status(), StatusCode::NOT_FOUND);
    client.clear_token().await.unwrap();
}
