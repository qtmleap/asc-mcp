# Signing and identifiers

Tools in `src/expansion/signing.rs`, using only the official App Store Connect API (Team API key). Request
shapes and enums follow Apple's OpenAPI 4.6.1. Nothing here has been run against Apple.

## Tools

| Area | Tools |
| --- | --- |
| Capabilities | `list_bundle_id_capabilities`, `enable_bundle_id_capability`, `update_bundle_id_capability`, `disable_bundle_id_capability` |
| Certificates | `create_certificate`, `get_certificate`, `update_certificate`, `revoke_certificate` |
| Bundle IDs | `update_bundle_id`, `delete_bundle_id` |
| Devices | `get_device`, `update_device` |
| Merchant IDs | `list_merchant_ids`, `get_merchant_id`, `create_merchant_id`, `update_merchant_id`, `delete_merchant_id`, `list_merchant_id_certificates` |
| Pass Type IDs | `list_pass_type_ids`, `get_pass_type_id`, `create_pass_type_id`, `update_pass_type_id`, `delete_pass_type_id`, `list_pass_type_id_certificates` |

They complement `create_bundle_id`, `list_bundle_ids`, `register_device`, `list_devices`, `list_certificates`,
`create_profile`, `get_profile`, `list_profiles` and `delete_profile`.

## Preview and confirmation

`disable_bundle_id_capability`, `update_certificate`, `revoke_certificate`, `delete_bundle_id`,
`delete_merchant_id` and `delete_pass_type_id` are two-step:

1. Call with the target arguments (`dry_run` defaults to `true`). Only `GET` requests are sent. The result shows
   the current state, the exact request and a `confirmation_token`.
2. Repeat the same arguments with `dry_run: false` and the token.

A token is single-use, expires after 15 minutes and is bound to the selected credential profile and key type, the
tool, its arguments and the state read at preview. If any of these changed, the call is refused and a new preview
is needed. Without named profiles, two keys of the same type are not told apart. Tokens are held in memory: a restart
discards them, and several server instances do not share them. A token proves a preview, not human approval.

The three `delete_*` previews list every related capability and profile, or certificate, across all pages, and
`disable_bundle_id_capability` searches every page. If a page fails, repeats a resource or leaves some
unaccounted for, or there are more than 50 pages of 200, the call fails and no token is issued.

No write is retried. After a timeout or transport error, read the resource before trying again.

## New App ID with App Groups

1. `create_bundle_id`
2. `enable_bundle_id_capability` with `capability_type: "APP_GROUPS"`
3. `associate_app_group` (Developer Portal session; the official API cannot assign a specific group)
4. `create_profile`

Capability changes can invalidate existing profiles. Regenerate them afterwards.

## Certificates

Generate the key pair and CSR outside MCP, for example:

```sh
openssl req -new -newkey rsa:2048 -nodes -keyout signing.key -out signing.csr -subj "/CN=Signing"
```

Pass the text of `signing.csr` as `csr_content`. Keep `signing.key` local.

Before anything is sent, the input must be exactly one PEM block whose content has the PKCS#10 structure. Private
keys, certificates and damaged or relabelled data are refused. The check parses the request with the `x509-cert`
crate and is structural: it does not verify the request's signature or whether Apple accepts its key type.

The signing tools omit `certificateContent` unless `include_content` (or `include_certificate_content` on
Merchant ID and Pass Type ID tools) is set. The older `list_certificates` is unchanged by this module.

## Limits

- `INCREASED_MEMORY_LIMIT` is not in the official enum; use `enable_increased_memory_limit`.
- iCloud container assignment and App Group removal have no official operation and are not implemented.
- Apple offers no device deletion; use `update_device` with `status: "DISABLED"`.
- Provisioning profiles cannot be edited; create a new one and delete the old one.
- Which setting keys and options Apple accepts for each capability is not described by the schema and is not
  checked locally.
