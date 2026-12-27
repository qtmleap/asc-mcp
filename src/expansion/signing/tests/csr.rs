//! Only a real PKCS#10 request may be sent to Apple.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

fn der(pem: &str) -> Vec<u8> {
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    STANDARD.decode(body).unwrap()
}
fn armor(der: &[u8]) -> String {
    format!(
        "-----BEGIN CERTIFICATE REQUEST-----\n{}\n-----END CERTIFICATE REQUEST-----",
        STANDARD.encode(der)
    )
}
/// One DER element.
fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let length = content.len();
    let mut out = vec![tag];
    match length {
        0..=0x7f => out.push(length as u8),
        0x80..=0xff => out.extend([0x81, length as u8]),
        _ => out.extend([0x82, (length >> 8) as u8, length as u8]),
    }
    out.extend(content);
    out
}
fn algorithm() -> Vec<u8> {
    tlv(0x30, &tlv(0x06, &[0x2a, 0x03, 0x04]))
}
/// A minimal request built from its parts.
fn request(version: u8, attributes: &[u8], signature: &[u8]) -> Vec<u8> {
    request_with(version, &[], &[0, 4], attributes, signature)
}
fn request_with(
    version: u8,
    subject: &[u8],
    key: &[u8],
    attributes: &[u8],
    signature: &[u8],
) -> Vec<u8> {
    let key = tlv(0x30, &[algorithm(), tlv(0x03, key)].concat());
    let info = [
        tlv(0x02, &[version]),
        tlv(0x30, subject),
        key,
        attributes.to_vec(),
    ]
    .concat();
    tlv(
        0x30,
        &[tlv(0x30, &info), algorithm(), tlv(0x03, signature)].concat(),
    )
}

async fn send(client: &ApiClient, csr: String) -> anyhow::Result<Value> {
    run(
        client,
        "create_certificate",
        json!({"csr_content":csr,"certificate_type":"DISTRIBUTION"}),
    )
    .await
}

#[tokio::test]
async fn valid_requests_are_sent() {
    let (server, client) = setup();
    let post = reply(&server, POST, "/v1/certificates", 201, certificate());
    send(&client, CSR.into()).await.unwrap();
    send(&client, CSR.replace('\n', "\r\n")).await.unwrap();
    send(
        &client,
        CSR.replace("CERTIFICATE REQUEST", "NEW CERTIFICATE REQUEST"),
    )
    .await
    .unwrap();
    // Keeps the rejected variants below honest: the same builder can pass.
    send(&client, armor(&request(0, &[0xa0, 0], &[0, 1])))
        .await
        .unwrap();
    post.assert_calls(4);
}

#[tokio::test]
async fn malformed_or_mislabeled_data_is_never_sent() {
    let (server, client) = setup();
    let any = server.mock(|when, then| {
        when.path_includes("/v1/");
        then.status(500);
    });
    let valid = der(CSR);
    let certificate = include_str!("fixtures/certificate.pem");
    let mut trailing = valid.clone();
    trailing.push(0);
    let mut inner_length = valid.clone();
    // The first inner SEQUENCE header is `30 82 hh ll` at offset 4.
    inner_length[7] = inner_length[7].wrapping_add(1);
    let mut indefinite = valid.clone();
    indefinite[1] = 0x80;
    // PKCS#8: version, algorithm, OCTET STRING.
    let private_key = tlv(
        0x30,
        &[tlv(0x02, &[0]), algorithm(), tlv(0x04, b"SENTINEL")].concat(),
    );
    let public_key = tlv(0x30, &[algorithm(), tlv(0x03, &[0, 4])].concat());
    for (case, csr) in [
        ("sequence with one integer", armor(&[0x30, 3, 2, 1, 0])),
        ("empty sequence", armor(&[0x30, 0])),
        ("empty body", armor(&[])),
        ("certificate as request", armor(&der(certificate))),
        ("certificate", certificate.to_owned()),
        ("private key as request", armor(&private_key)),
        ("public key as request", armor(&public_key)),
        ("truncated", armor(&valid[..valid.len() - 1])),
        ("trailing byte", armor(&trailing)),
        ("wrong inner length", armor(&inner_length)),
        ("indefinite length", armor(&indefinite)),
        ("version 1", armor(&request(1, &[0xa0, 0], &[0, 1]))),
        ("no attributes", armor(&request(0, &[], &[0, 1]))),
        ("empty signature", armor(&request(0, &[0xa0, 0], &[0]))),
        (
            "partial signature byte",
            armor(&request(0, &[0xa0, 0], &[1, 2])),
        ),
        (
            "empty public key",
            armor(&request_with(0, &[], &[0], &[0xa0, 0], &[0, 1])),
        ),
        (
            "partial public key byte",
            armor(&request_with(0, &[], &[1, 2], &[0xa0, 0], &[0, 1])),
        ),
        (
            "empty name component",
            armor(&request_with(0, &[0x31, 0], &[0, 4], &[0xa0, 0], &[0, 1])),
        ),
        (
            "attribute that is not one",
            armor(&request(0, &[0xa0, 3, 2, 1, 0], &[0, 1])),
        ),
        ("two requests", format!("{CSR}{CSR}")),
        ("not base64", CSR.replace("MII", "M!I")),
        ("no armor", STANDARD.encode(&valid)),
    ] {
        let error = send(&client, csr).await.expect_err(case).to_string();
        assert!(error.contains("csr_content"), "{case}: {error}");
        assert!(!error.contains("SENTINEL"), "{case}");
    }
    // Every truncation fails cleanly.
    for end in 0..valid.len() {
        assert!(send(&client, armor(&valid[..end])).await.is_err(), "{end}");
    }
    any.assert_calls(0);
}
