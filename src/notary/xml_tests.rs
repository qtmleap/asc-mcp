use super::*;

#[test]
fn parses_initiate_result_with_namespace_and_attributes() {
    let xml = "\u{feff}\n  <?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\n<InitiateMultipartUploadResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\" note='a>b'>\
<Bucket>b-1</Bucket><Key>a/App.dmg</Key><UploadId>abc&#43;def&#x2B;&amp;</UploadId></InitiateMultipartUploadResult>\n";
    let parsed = parse_s3_xml(xml.as_bytes()).unwrap();
    assert_eq!(parsed.root_name, "InitiateMultipartUploadResult");
    assert_eq!(parsed.child("UploadId"), Some("abc+def+&"));
    assert_eq!(parsed.child("Key"), Some("a/App.dmg"));
}

#[test]
fn parses_prefixed_names_and_nested_children() {
    let xml = "<s3:InitiateMultipartUploadResult xmlns:s3=\"x\"><s3:UploadId>u1</s3:UploadId><Owner><ID>x</ID></Owner><Empty/></s3:InitiateMultipartUploadResult>";
    let parsed = parse_s3_xml(xml.as_bytes()).unwrap();
    assert_eq!(parsed.root_name, "InitiateMultipartUploadResult");
    assert_eq!(parsed.child("UploadId"), Some("u1"));
    assert_eq!(parsed.child("Owner"), Some(""));
    assert_eq!(parsed.child("Empty"), Some(""));
}

#[test]
fn parses_complete_result_with_keepalive_whitespace() {
    let xml = "<?xml version=\"1.0\"?>\n          \n<CompleteMultipartUploadResult><ETag>&quot;e&quot;</ETag></CompleteMultipartUploadResult>";
    let parsed = parse_s3_xml(xml.as_bytes()).unwrap();
    assert_eq!(parsed.root_name, "CompleteMultipartUploadResult");
    assert_eq!(parsed.child("ETag"), Some("\"e\""));
}

#[test]
fn parses_error_document() {
    let parsed = parse_s3_xml(
        b"<Error><Code>InternalError</Code><Message>We encountered an internal error.</Message></Error>",
    )
    .unwrap();
    assert_eq!(parsed.root_name, "Error");
    assert_eq!(parsed.child("Code"), Some("InternalError"));
}

#[test]
fn rejects_unsafe_or_malformed_documents() {
    let deep = format!("{}{}", "<a>".repeat(17), "</a>".repeat(17));
    for bad in [
        "<!DOCTYPE x [<!ENTITY e SYSTEM \"file:///etc/passwd\">]><Error>&e;</Error>",
        "<Error><![CDATA[x]]></Error>",
        "<Error><!-- c --></Error>",
        "<Error><Code>x</Cod></Error>",
        "<Error></Error>trailing",
        "<Error></Error><Error></Error>",
        "<Error><Code>&unknown;</Code></Error>",
        "<Error><Code>&#xD800;</Code></Error>",
        "<Error><Code>a & b</Code></Error>",
        "<Error a=b></Error>",
        "<Error>",
        "",
        "text<Error/>",
        "<?pi x?><Error/>",
        "<Error><?pi x?></Error>",
        deep.as_str(),
    ] {
        assert!(parse_s3_xml(bad.as_bytes()).is_err(), "{bad}");
    }
    assert!(parse_s3_xml(&vec![b' '; MAX_XML_BYTES + 1]).is_err());
}

#[test]
fn escapes_text() {
    assert_eq!(escape("\"a\"<&>'"), "&quot;a&quot;&lt;&amp;&gt;&apos;");
    assert_eq!(unescape(&escape("\"etag\"&<>")).unwrap(), "\"etag\"&<>");
}
