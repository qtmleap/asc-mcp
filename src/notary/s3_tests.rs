use super::*;
use crate::notary::{
    files::{Denylist, open_artifact},
    policy::LocalFilePolicy,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use zeroize::Zeroizing;

/// Reads one HTTP request (headers plus `Content-Length` body); returns the
/// number of body bytes received.
async fn read_request(stream: &mut tokio::net::TcpStream) -> usize {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let Ok(n) = stream.read(&mut chunk).await else {
            return 0;
        };
        if n == 0 {
            return 0;
        }
        buf.extend_from_slice(&chunk[..n]);
        let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
        let length = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0);
        while buf.len() < end + 4 + length {
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        return buf.len() - end - 4;
    }
}

#[tokio::test]
async fn failure_after_a_fully_sent_attempt_stays_ambiguous() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("App.dmg");
    let body = b"fully-sent-body-0123456789";
    std::fs::write(&path, body).unwrap();
    let artifact = open_artifact(
        &LocalFilePolicy::Unrestricted,
        path.to_str().unwrap(),
        &Denylist::default(),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let grow = path.clone();
    let server = tokio::spawn(async move {
        // Attempt 1: receive the whole body, modify the artifact, then drop
        // the connection without a response (transport failure).
        let (mut stream, _) = listener.accept().await.unwrap();
        let received = read_request(&mut stream).await;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&grow)
            .unwrap();
        std::io::Write::write_all(&mut file, b"grown").unwrap();
        let _ = stream.shutdown().await;
        drop(stream);
        // Attempt 2 (if any): accept and drop.
        if let Ok(Ok((s, _))) =
            tokio::time::timeout(Duration::from_secs(3), listener.accept()).await
        {
            drop(s);
        }
        received
    });
    let session = S3Session::new(
        StsCredentials {
            access_key_id: "AKIDTEST".into(),
            secret_access_key: Zeroizing::new("secret".into()),
            session_token: Zeroizing::new("token".into()),
        },
        S3Target {
            bucket: "bucket".into(),
            object: "App.dmg".into(),
            endpoint: Some(Url::parse(&format!("http://{addr}")).unwrap()),
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        put_object(&session, &artifact, deadline),
    )
    .await
    .expect("put_object must finish");
    match result {
        Err(UploadFailure::Ambiguous { reason }) => {
            assert!(reason.contains("modified"), "{reason}")
        }
        other => panic!("expected ambiguous outcome, got {other:?}"),
    }
    let received = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server must finish")
        .unwrap();
    assert_eq!(received, body.len());
}
