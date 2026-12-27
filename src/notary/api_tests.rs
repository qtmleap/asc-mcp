use super::*;

#[test]
fn classifies_statuses() {
    assert!(NotaryStatusClass::classify(Some("Accepted")).is_terminal());
    assert!(!NotaryStatusClass::classify(Some("In Progress")).is_terminal());
    assert_eq!(
        NotaryStatusClass::classify(Some("Queued_Future")),
        NotaryStatusClass::Unknown
    );
    assert_eq!(
        NotaryStatusClass::classify(None),
        NotaryStatusClass::Unknown
    );
}

#[test]
fn error_detail_is_sanitized_and_capped() {
    let body =
        json!({"errors":[{"code":"NOT_FOUND","detail":format!("bad\n{}", "x ".repeat(250))}]});
    let resp = NotaryHttpResponse {
        status: 404,
        body: Zeroizing::new(serde_json::to_vec(&body).unwrap()),
    };
    let text = api_error(&resp).to_string();
    assert!(text.starts_with("Apple Notary API returned HTTP 404 (NOT_FOUND: bad x"));
    assert!(!text.contains('\n'));
    assert!(text.len() < 300);
    let plain = NotaryHttpResponse {
        status: 500,
        body: Zeroizing::new(b"<html>".to_vec()),
    };
    assert_eq!(
        api_error(&plain).to_string(),
        "Apple Notary API returned HTTP 500"
    );
}

#[test]
fn new_submission_parses_into_zeroizing_fields() {
    let body = br#"{"data":{"id":"2EFE2717-52ef-43a5-96dc-0797e4ca1041","type":"newSubmissions","attributes":{"awsAccessKeyId":"ASIA1","awsSecretAccessKey":"s3cr3t","awsSessionToken":"tok","bucket":"b-1","object":"o/App.dmg"}},"meta":{}}"#;
    let env: NewSubmissionEnvelope = serde_json::from_slice(body).unwrap();
    assert_eq!(env.data.attributes.aws_secret_access_key.as_str(), "s3cr3t");
    let parsed = parse_new_submission(body).unwrap();
    assert_eq!(parsed.id, "2efe2717-52ef-43a5-96dc-0797e4ca1041");
    let info = SubmissionInfo::from_data(SubmissionData {
        id: "2efe2717-52ef-43a5-96dc-0797e4ca1041".into(),
        attributes: SubmissionAttributes {
            status: Some("Weird".into()),
            ..Default::default()
        },
    })
    .unwrap();
    assert!(info.unknown_status);
    assert!(serde_json::to_value(&info).unwrap()["unknown_status"] == json!(true));
}

#[test]
fn malformed_credentials_keep_the_submission_id() {
    let body = br#"{"data":{"id":"2EFE2717-52ef-43a5-96dc-0797e4ca1041","attributes":{"awsAccessKeyId":"ASIA1","awsSecretAccessKey":"s3cr3t","bucket":"b"}}}"#;
    let err = parse_new_submission(body).err().unwrap().to_string();
    assert!(
        err.contains("2efe2717-52ef-43a5-96dc-0797e4ca1041"),
        "{err}"
    );
    assert!(
        err.contains("get_notarization_status") && !err.contains("s3cr3t"),
        "{err}"
    );
    for bad in [&br#"{"data":{"id":"nope","attributes":{}}}"#[..], b"{}"] {
        let err = parse_new_submission(bad).err().unwrap().to_string();
        assert!(!err.contains("created"), "{err}");
    }
}

#[test]
fn status_response_must_match_requested_submission() {
    let resp = |id: &str| NotaryHttpResponse {
        status: 200,
        body: Zeroizing::new(
            serde_json::to_vec(&json!({"data":{"id":id,"attributes":{"status":"Accepted"}}}))
                .unwrap(),
        ),
    };
    let wanted = "2efe2717-52ef-43a5-96dc-0797e4ca1041";
    let info = parse_submission(resp(&wanted.to_uppercase()), wanted).unwrap();
    assert_eq!(info.submission_id, wanted);
    let other = "00000000-0000-4000-8000-000000000001";
    let err = parse_submission(resp(other), wanted)
        .unwrap_err()
        .to_string();
    assert!(err.contains(other) && err.contains(wanted), "{err}");
}

#[test]
fn error_details_redact_echoed_secrets() {
    let body = json!({"errors":[{"code":"FORBIDDEN","detail":"denied for https://b.s3.amazonaws.com/o?X-Amz-Signature=SENTINELSIG with Bearer SENTINELJWT"}]});
    let resp = NotaryHttpResponse {
        status: 403,
        body: Zeroizing::new(serde_json::to_vec(&body).unwrap()),
    };
    let text = api_error(&resp).to_string();
    assert!(
        !text.contains("SENTINELSIG") && !text.contains("SENTINELJWT"),
        "{text}"
    );
    assert!(text.contains("FORBIDDEN: denied for"), "{text}");
}
