//! Alternative distribution domains and packages.
use super::routes::{Field, Kind, Op, Route, attr, rel, route};

const DOMAIN: &[Field] = &[
    attr("domain", "domain", Kind::Str, true),
    attr("reference_name", "referenceName", Kind::Str, true),
];

pub const ROUTES: &[Route] = &[
    route(
        "list_alternative_distribution_domains",
        "List alternative distribution domains",
        "/v1/alternativeDistributionDomains",
        None,
        Op::List,
    ),
    route(
        "get_alternative_distribution_domain",
        "Get an alternative distribution domain",
        "/v1/alternativeDistributionDomains/{}",
        Some("domain_id"),
        Op::Get,
    ),
    route(
        "create_alternative_distribution_domain",
        "Register a domain that may distribute your apps",
        "/v1/alternativeDistributionDomains",
        None,
        Op::Create("alternativeDistributionDomains", DOMAIN),
    ),
    route(
        "delete_alternative_distribution_domain",
        "Remove an alternative distribution domain",
        "/v1/alternativeDistributionDomains/{}",
        Some("domain_id"),
        Op::Delete,
    ),
    route(
        "get_app_alternative_distribution_key",
        "Get the alternative distribution key of an app",
        "/v1/apps/{}/alternativeDistributionKey",
        Some("app_id"),
        Op::Get,
    ),
    route(
        "create_alternative_distribution_package",
        "Request an alternative distribution package for an App Store version",
        "/v1/alternativeDistributionPackages",
        None,
        Op::Create(
            "alternativeDistributionPackages",
            &[rel(
                "version_id",
                "appStoreVersion",
                "appStoreVersions",
                true,
            )],
        ),
    ),
    route(
        "list_alternative_distribution_package_versions",
        "List versions of an alternative distribution package; URLs are redacted",
        "/v1/alternativeDistributionPackages/{}/versions",
        Some("package_id"),
        Op::List,
    ),
    route(
        "get_alternative_distribution_package_version",
        "Get an alternative distribution package version; URL is redacted",
        "/v1/alternativeDistributionPackageVersions/{}",
        Some("package_version_id"),
        Op::Get,
    ),
    route(
        "list_alternative_distribution_package_variants",
        "List variants of a package version; URLs and key blobs are redacted",
        "/v1/alternativeDistributionPackageVersions/{}/variants",
        Some("package_version_id"),
        Op::List,
    ),
    route(
        "list_alternative_distribution_package_deltas",
        "List deltas of a package version; URLs and key blobs are redacted",
        "/v1/alternativeDistributionPackageVersions/{}/deltas",
        Some("package_version_id"),
        Op::List,
    ),
];
