use super::*;
use crate::notary::{
    files::{Denylist, open_artifact},
    policy::LocalFilePolicy,
    s3::S3Target,
    sigv4::StsCredentials,
};
use httpmock::{Method as M, MockServer};
use std::sync::atomic::Ordering;
use zeroize::Zeroizing;

#[test]
fn complete_body_escapes_etags() {
    let body = complete_body(&["\"a&b\"".into(), "\"c\"".into()]);
    assert!(
        body.contains("<Part><PartNumber>1</PartNumber><ETag>&quot;a&amp;b&quot;</ETag></Part>")
    );
    assert!(body.contains("<PartNumber>2</PartNumber>"));
    assert!(body.starts_with("<CompleteMultipartUpload xmlns="));
}

#[tokio::test]
async fn stalled_artifact_read_stops_at_deadline_and_aborts() {
    let s3 = MockServer::start_async().await;
    let base = "/bucket/obj.dmg";
    s3.mock_async(|when, then| {
        when.method(M::POST).path(base).query_param_exists("uploads");
        then.status(200)
            .body("<InitiateMultipartUploadResult><UploadId>UP1</UploadId></InitiateMultipartUploadResult>");
    })
    .await;
    let abort = s3
        .mock_async(|when, then| {
            when.method(M::DELETE)
                .path(base)
                .query_param("uploadId", "UP1");
            then.status(204);
        })
        .await;
    let part = s3
        .mock_async(|when, then| {
            when.method(M::PUT).path(base);
            then.status(200).header("ETag", "\"e\"");
        })
        .await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("App.dmg");
    std::fs::write(&path, b"0123456789ABCDE").unwrap();
    let artifact = open_artifact(
        &LocalFilePolicy::Unrestricted,
        path.to_str().unwrap(),
        &Denylist::default(),
    )
    .unwrap();
    let creds = StsCredentials {
        access_key_id: "AKIDTEST".into(),
        secret_access_key: Zeroizing::new("secret".into()),
        session_token: Zeroizing::new("token".into()),
    };
    let target = S3Target {
        bucket: "bucket".into(),
        object: "obj.dmg".into(),
        endpoint: Some(url::Url::parse(&s3.base_url()).unwrap()),
    };
    let session = S3Session::new(creds, target).unwrap();
    let config = S3UploadConfig {
        multipart_threshold: 4,
        part_size: 6,
    };
    READ_STALL_MS.store(2_000, Ordering::Relaxed);
    let started = Instant::now();
    let deadline = started + Duration::from_millis(300);
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        upload_multipart(&session, &artifact, &config, deadline),
    )
    .await
    .expect("upload must stop at its own deadline");
    READ_STALL_MS.store(0, Ordering::Relaxed);
    assert!(started.elapsed() < Duration::from_millis(1_500));
    match result {
        Err(UploadFailure::Confirmed {
            reason,
            multipart_aborted,
        }) => {
            assert!(reason.contains("stalled"), "{reason}");
            assert!(multipart_aborted);
        }
        other => panic!("unexpected outcome: {:?}", other.map(|r| r.mode)),
    }
    abort.assert_calls_async(1).await;
    part.assert_calls_async(0).await;
}
