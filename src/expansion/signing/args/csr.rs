//! Structural check of a PKCS#10 `CertificationRequest` (RFC 2986). It tells a
//! request apart from certificates, keys and damaged input; it does not verify
//! the signature or judge algorithms, which Apple does.
use x509_cert::{
    der::{Decode, asn1::BitString},
    request::CertReq,
};

/// Whole, non-empty bytes, as keys and signatures are encoded.
fn filled(bits: &BitString) -> bool {
    bits.as_bytes().is_some_and(|bytes| !bytes.is_empty())
}

/// The whole buffer is exactly one certification request.
pub fn is_request(der: &[u8]) -> bool {
    // `from_der` checks the DER structure and refuses trailing data. The rest
    // is well-formed DER that no usable request contains.
    CertReq::from_der(der).is_ok_and(|request| {
        filled(&request.signature)
            && filled(&request.info.public_key.subject_public_key)
            && request.info.subject.0.iter().all(|rdn| !rdn.0.is_empty())
    })
}
