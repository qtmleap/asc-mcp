# Commerce setup

These tools set up auto-renewable subscriptions from an empty app to a version attached for App Review. They
cover gap C1 and need public API credentials. Request shapes follow Apple's OpenAPI 4.6.1 and are tested against
a mock server only. **Nothing here has been verified against the live API.**

## Order of work

1. `create_subscription_group`, then the existing `create_subscription_group_version` and
   `create_subscription_group_localization`.
2. `create_subscription`, then the existing `create_subscription_version`,
   `create_subscription_localization` and `create_subscription_plan_availability`.
3. `set_subscription_prices`, twice: preview, then apply.
4. `upload_subscription_review_screenshot`.
5. The existing `create_review_submission`, `add_review_submission_item` (with `subscription_version_id`, and
   `subscription_group_version_id` for a new group) and `submit_review_submission`.

## Tools

| Area | Tools |
| --- | --- |
| Groups | `create_`, `update_`, `delete_subscription_group` |
| Subscriptions | `create_`, `update_`, `delete_subscription` |
| Prices | `list_subscription_prices`, `set_subscription_prices`, `delete_subscription_price` |
| Introductory offers | `list_subscription_introductory_offers`; `create_`, `update_`, `delete_subscription_introductory_offer` |
| Promotional offers | `list_subscription_promotional_offers`, `list_subscription_promotional_offer_prices`; `get_`, `create_`, `update_`, `delete_subscription_promotional_offer` |
| Offer codes | `list_subscription_offer_code_prices`; `list_`, `create_`, `update_` for custom codes and one-time-use batches; `get_subscription_offer_code_one_time_use_code_values` |
| Grace period | `get_`, `update_subscription_grace_period` |
| Review screenshots | `get_`, `upload_`, `delete_subscription_review_screenshot`; the same for `in_app_purchase` |

Unknown arguments, nulls, malformed IDs, bad dates and values outside Apple's enums are refused before any request.

## Setting prices

`set_subscription_prices` defaults to `dry_run: true`, which sends only GET requests. For each territory it
returns the currency, old price, new price, scheduled changes, the effect on existing subscribers and the exact
request. To apply, repeat the same arguments with `dry_run: false` and the returned `confirmation_token`.

- The token lasts 15 minutes, works once, and is bound to the request and the prices seen in the preview. It is
  lost when the server restarts. It proves that a preview happened, not that a person approved it.
- When a price goes up, `preserve_current_price` is required. When a price goes down, `true` is refused, because
  Apple does not preserve prices on a decrease. Send increases and decreases in separate calls when you want to
  preserve prices.
- Without `plan_type`, prices are compared with the `UPFRONT` plan, and Apple chooses the plan for the write.
- If a different price already starts in a territory on the requested `start_date`, the call is refused. Delete that
  scheduled price or choose another date.
- One call takes up to 50 territories and sends one request per territory. It stops at the first failure and
  names the territories that were applied, that failed and that were not sent. Territories already at the
  requested price are skipped, so previewing the same list again shows what remains.

## Offers and codes

- `FREE_TRIAL` offers take no price point. Paid introductory offers need a territory and its price point.
- Apple lets you change only the end date of an introductory offer and only the prices of a promotional offer.
  Treat
  `update_subscription_promotional_offer` as a full replacement and send the complete price list. That it replaces
  rather than adds is an assumption from the request shape.
- Redeemable codes are returned only with `include_values: true`. Otherwise the tool reports the number of CSV
  lines, which includes a header line if Apple sends one.

## Screenshots

Uploads accept PNG or JPEG bytes in `file_data_base64`, up to 32 MiB. `file_path` is not accepted. If a transfer
fails after the reservation, the error gives the screenshot ID and the delete tool to run before trying again.

## Not covered

- Quantity price tiers, `multiSeatStatus`, `marketSettings` and retention messaging.
- The per-product `subscriptionSubmissions`, `subscriptionGroupSubmissions` and `inAppPurchaseSubmissions` endpoints;
  use versions with `add_review_submission_item`.
- The deprecated `subscriptionAvailabilities` endpoint; use the plan availability tools.
