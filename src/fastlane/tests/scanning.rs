use super::*;
use crate::fastlane::scan::Scanner;

#[test]
fn classifies_failures_from_fastlane_and_security_text() {
    use ErrorCode::*;
    for (text, expected) in [
        (
            "[!] Invalid password passed via 'MATCH_PASSWORD'",
            MatchPasswordInvalid,
        ),
        (
            "Neither the MATCH_PASSWORD environment variable nor the local keychain",
            MatchPasswordInvalid,
        ),
        (
            "[!] Error cloning certificates repo, please make sure",
            GitAccessFailed,
        ),
        (
            "No code signing identity found and cannot create a new one because you enabled `readonly`",
            ReadonlyMissingAssets,
        ),
        (
            "[!] No matching provisioning profiles found and cannot create",
            ReadonlyMissingAssets,
        ),
        (
            "Your certificate 'A.cer' is not valid, please check end date and renew it if necessary",
            ReadonlyMissingAssets,
        ),
        (
            "security: SecKeychainItemImport: MAC verification failed",
            KeychainImportFailed,
        ),
        (
            "[!] Could not locate the provided keychain. Tried:",
            KeychainError,
        ),
        (
            "[!] Syntax error in your configuration file './fastlane/Matchfile' on line 1",
            MatchConfigurationError,
        ),
        ("[!] No value found for 'git_url'", MatchConfigurationError),
        (
            "invalid option: --renew_expired_certs",
            MatchConfigurationError,
        ),
        ("something else", FastlaneFailed),
        ("", FastlaneFailed),
    ] {
        assert_eq!(Signals::of(text).failure(false), Some(expected), "{text}");
    }
    // The error that ended the run wins over an ignored keychain message.
    let both = "SecKeychainItemImport: x\n[!] No matching provisioning profiles found";
    assert_eq!(
        Signals::of(both).failure(false),
        Some(ReadonlyMissingAssets)
    );
}

#[test]
fn a_clean_exit_with_a_logged_keychain_error_is_a_failure() {
    use ErrorCode::*;
    for text in [
        "Security::Error",
        "Unable to import",
        "SecKeychain",
        "SecKeychainItemImport: failed",
        "User interaction is not allowed",
        "Could not import",
    ] {
        let signals = Signals::of(text);
        assert_eq!(signals.failure(true), Some(KeychainImportFailed), "{text}");
    }
    for text in [
        "SecKeychainItemSetAccessWithPassword: refused",
        "The user name or passphrase you entered is not correct.",
        "Could not configure imported keychain item (certificate)",
    ] {
        assert_eq!(
            Signals::of(text).failure(true),
            Some(KeychainError),
            "{text}"
        );
    }
    let done = "All required keys, certificates and provisioning profiles are installed";
    assert_eq!(Signals::of(done).failure(true), None);
}

#[test]
fn finds_signatures_across_any_chunk_boundary_and_after_a_long_log() {
    let text = "fastlane 2.243.0\nSecKeychainItemSetAccessWithPassword\n";
    for size in 1..text.len() {
        let mut scanner = Scanner::default();
        for chunk in text.as_bytes().chunks(size) {
            scanner.push(chunk);
        }
        assert_eq!(scanner.finish(), Signals::of(text), "chunks of {size}");
    }
    let mut scanner = Scanner::default();
    for _ in 0..20 {
        scanner.push(&[b'x'; 8192]);
    }
    scanner.push(b"\nUnable to import");
    let signals = scanner.finish();
    assert_eq!(signals.failure(true), Some(ErrorCode::KeychainImportFailed));
}

#[test]
fn reads_the_version_line_only() {
    for (text, expected) in [
        (
            "fastlane installation at path:\n/a/fastlane-1.2.3/bin\n---\nfastlane 2.243.0\n",
            Some((2, 243, 0)),
        ),
        ("fastlane 2.237.0", Some((2, 237, 0))),
        ("ruby 3.4.1\n", None),
        ("see fastlane 1.0.0\n", None),
        ("fastlane 2.x.0\n", None),
        ("fastlane 2.243\n", None),
    ] {
        assert_eq!(Signals::of(text).version, expected, "{text}");
    }
}
