# Tools and Resources Catalog

Reference for `dropout-studio-admin`. Catalogs the 3 read-only resources, the 15 Studio tools and the 24 Horcrux bridge tools exposed by the admin MCP server. All inputs are validated fail-closed; invalid arguments return a tool result with `isError: true`.

## Shared Conventions

- **Bounds and enums:** bounds are written as `min..max`; examples include `1..300`, `1..100`, `1..160`, `1..1024`, `1..500`, `1..2000`, `1..50` and `0..100`. Strings marked `<=N` accept at most N characters. Optional fields end with `?`. Enum fields accept only the exact string values listed for that field.
- **Pagination:** list tools accept an opaque `cursor` (1..300 characters, or as noted) and return one page with a next cursor. `page` is an integer `>= 1`; `limit` on `studio_chat_get` is an integer `1..500` (default 500). `studio_onboarding_list` returns 100 rows per page.
- **Confirmation:** the 9 guarded tools across both families and the 13 guarded `horcrux_operations_action` actions are previewed by calling the tool with its critical parameters and **omit `confirmationToken`**; the server runs `loadPreview` and returns `requiresConfirmation: true`, `tool`, `preview`, `confirmationToken`, `expiresAt`, `confirmationAccepted: false`. Execute within `300_000` ms with identical critical parameters, the same `X-Admin-Operator`, and `confirmationToken`. There is no `preview` parameter. See `references/connection-and-auth.md` for the full protocol and all 8 failure reasons.
- **Revisions:** mutating Horcrux tools carry the current record `revision` (integer `>= 1`, or `requestRevision >= 0` for feedback publication/merge). A stale revision fails; re-read the record before retrying. Studio tools address records by `id`/`key` without a revision field.
- **Redaction:** personal data (email, phone, name) is masked by default; payout details are redacted unless the literal `includePayoutDetails: true` is passed; secret values and credentials are never returned; asset metadata, attachment metadata and exports return protected or encoded URLs, never raw binary or secret content.
- **Horcrux re-authentication:** any Horcrux bridge tool may return `{ "requiresReauth": true, "returnTo": "/admin/horcrux/..." }` when recent-auth has expired. Stop, ask the operator to re-authorize at `returnTo`, wait for confirmation, then retry once.

## Resources (3, read-only)

| URI | MIME | Contents and redaction |
| --- | --- | --- |
| `studio://admin/overview` | `application/json` | Invokes `studio_overview_get`: live aggregate snapshot of queues, counts and alerts. No personal data or secrets. |
| `studio://admin/horcrux/shell` | `application/json` | Invokes `horcrux_shell_get`: badges and recent-auth expiry metadata. NOT markdown documentation; never executes commands or reveals credentials. |
| `studio://admin/connection-guide` | `text/markdown` | Static connection and guardrail guide: endpoint, Bearer auth, operator header default `support@dropoutstudio.co`, rate limits, 256 KiB body cap, error matrix and confirmation protocol. |

List resources with the MCP method `resources/list` and read one with `resources/read`. An unknown resource URI returns JSON-RPC `-32602`; a failed resource read returns `-32603`. Resource reads never mutate state and never require confirmation.

## Studio Tools (15 total: 12 unguarded, 3 guarded)

### Unguarded Studio tools (12)

#### `studio_overview_get`
- **Input:** `{}`.
- **Behavior:** read-only, idempotent aggregate overview. **Redaction:** aggregates only; no personal data or secrets.

#### `studio_onboarding_list`
- **Input:** `{ cursor?: string (1..300) }`.
- **Behavior:** read-only, 100 rows per page. **Redaction:** applicant personal data masked.

#### `studio_onboarding_get`
- **Input:** `{ id: string (1..100) }`.
- **Behavior:** read-only; returns `submission`, `markdown`, `proposalPrompt`, `proposalDocument`. **Redaction:** applicant personal data masked in the preview fields.

#### `studio_onboarding_update_status`
- **Input:** `{ id: string (1..100), status: "new" | "contacted" | "onboarded" | "declined" }`.
- **Behavior:** non-destructive, idempotent status change. Records in `incomplete` status are non-editable and must not be forced into another status. **Redaction:** applicant personal data masked.

#### `studio_onboarding_export_csv`
- **Input:** `{}`.
- **Behavior:** read-only, injection-safe CSV export. **Redaction:** personal data masked as in list views; CSV cells are sanitized against formula injection.

#### `studio_referral_list`
- **Input:** `{ cursor?: string (1..300) }`.
- **Behavior:** read-only list. **Redaction:** payout details redacted.

#### `studio_referral_get`
- **Input:** `{ id: string (1..100), includePayoutDetails?: boolean }`.
- **Behavior:** read-only record detail. **Redaction:** payout details redacted unless the literal `includePayoutDetails: true` is passed.

#### `studio_referral_update_status`
- **Input:** `{ id: string (1..100), status: "new" | "contacted" | "converted" | "paid" | "declined" }`.
- **Behavior:** non-destructive, idempotent status change. **Redaction:** payout details redacted.

#### `studio_referral_export_csv`
- **Input:** `{ includePayoutDetails: true }`.
- **Behavior:** read-only CSV export that requires the literal boolean `includePayoutDetails: true`; missing, `false` or string values are rejected. **Redaction:** payout details never appear in logs or reports; only the literal flag selects the detailed export.

#### `studio_chat_list`
- **Input:** `{ cursor?: string (1..300) }`.
- **Behavior:** read-only conversation list. **Redaction:** participant personal data masked.

#### `studio_chat_get`
- **Input:** `{ id: string (1..100), limit?: int (1..500, default 500) }`.
- **Behavior:** read-only; returns `conversation`, `messages`, `truncated`, `totalCount`. When `truncated` is true, older messages were dropped beyond `limit`; never act on a truncated transcript without acknowledging the gap. **Redaction:** participant personal data masked.

#### `studio_asset_metadata`
- **Input:** `{ key: string (1..1024) }`.
- **Behavior:** read-only asset metadata plus an encoded `/admin/assets/...` URL. **Redaction:** never returns raw binary or signed credentials.

### Guarded Studio tools (3)

Call with the critical parameters and omit `confirmationToken` to preview; repeat with `confirmationToken` to execute.

#### `studio_onboarding_delete`
- **Input:** `{ id: string (1..100), confirmationToken?: string }`.
- **Behavior:** guarded deletion. Deletes R2 assets and the proposal PDF before the D1 row; if R2 deletion fails, the D1 row is left intact (dependency failure reported as an `isError: true` tool result). **Redaction:** response reports metadata only.

#### `studio_referral_delete`
- **Input:** `{ id: string (1..100), confirmationToken?: string }`.
- **Behavior:** guarded deletion. **Redaction:** payout details redacted.

#### `studio_chat_delete`
- **Input:** `{ id: string (1..100), confirmationToken?: string }`.
- **Behavior:** guarded deletion of a chat conversation. **Redaction:** participant personal data masked.

## Horcrux Bridge Tools (24 total: 18 unguarded, 6 guarded)

Bridge note: any Horcrux bridge tool may return `{ "requiresReauth": true, "returnTo": "/admin/horcrux/..." }` if recent-auth expired. Stop, ask the operator to re-authorize, then retry once. Redaction rules apply to every output.

### Unguarded Horcrux tools (18)

#### `horcrux_shell_get`
- **Input:** `{}`.
- **Behavior:** read-only; returns shell badges and recent-auth expiry metadata (not markdown docs).

#### `horcrux_home_get`
- **Input:** `{}`.
- **Behavior:** read-only; returns the home summary, attention items and recent events.

#### `horcrux_search`
- **Input:** `{ query: string (1..100) }`.
- **Behavior:** read-only; returns rewritten `/admin/horcrux/...` destinations.

#### `horcrux_stores_list`
- **Input:** `{ query?: string (<=100), page?: int >=1 }`.
- **Behavior:** read-only store search and pagination. **Redaction:** owner personal data masked.

#### `horcrux_store_get`
- **Input:** `{ storeId: string (1..160) }`.
- **Behavior:** read-only; returns store detail, transition analysis and starter policy. **Redaction:** owner personal data masked.

#### `horcrux_billing_list`
- **Input:** `{ filter?: string (<=80), page?: int >=1 }`.
- **Behavior:** read-only billing workspace: payment claims, history, subscriptions, overdue stores and `banglaQr.destination` for claim verification. **Redaction:** redacted summaries; inspect claim fields during the guarded preview.

#### `horcrux_feedback_list`
- **Input:** `{ q?: string (<=100), triage?: string (<=80), type?: string (<=80), page?: int >=1, id?: string (<=160) }`.
- **Behavior:** read-only feedback list or single-record lookup. **Redaction:** reporter personal data masked.

#### `horcrux_feedback_triage`
- **Input:** `{ id: string (1..160), revision: int >=1, triageState: string (1..80), internalNote?: string (<=2000), reason: string (10..500) }`.
- **Behavior:** non-destructive triage update guarded by `revision`. **Redaction:** internal notes stay admin-only.

#### `horcrux_feedback_publication`
- **Input:** `{ id: string (1..160), revision: int >=1, requestRevision: int >=0, lifecycle: string (1..80), publicTitle?: string (<=120), publicDescription?: string (<=1000), publicUpdate?: string (<=1000), published?: boolean, changelogUrl?: string (<=500), releaseId?: string (<=160), reason: string (10..500) }`.
- **Behavior:** non-destructive publication update guarded by `revision` and `requestRevision`. **Redaction:** reporter personal data masked.

#### `horcrux_feedback_github_sync`
- **Input:** `{ id: string (1..160), revision: int >=1, action: "push" | "reject", reason: string (10..500) }`.
- **Behavior:** non-destructive GitHub sync decision guarded by `revision`. **Redaction:** GitHub tokens and repository payloads never echoed.

#### `horcrux_feedback_export_info`
- **Input:** `{}`.
- **Behavior:** read-only; returns metadata for the protected `/admin/horcrux/feedback/export` tar URL.

#### `horcrux_feedback_attachment_info`
- **Input:** `{ attachmentId: string (1..160) }`.
- **Behavior:** read-only; returns attachment metadata plus a protected URL, never raw binary.

#### `horcrux_operations_get`
- **Input:** `{ sandboxProofRun?: string (1..160) }`.
- **Behavior:** read-only; returns incidents, security state and the starter review workspace. **Redaction:** personal data masked.

#### `horcrux_releases_list`
- **Input:** `{}`.
- **Behavior:** read-only release list with revisions.

#### `horcrux_releases_create`
- **Input:** `{ publicKey: string (regex ^[a-z0-9][a-z0-9-]{2,140}$), releasedOn: string (1..40), availability: "unavailable" | "preview" | "limited" | "generally_available" | "retired", title: string (3..160), summary: string (10..2000), highlights: string[] (min 1, each <=500), category: string (1..80), maturity: string (1..80), evidenceReference: string (1..500), statusNote: string (1..500), published?: boolean, reason: string (10..500) }`.
- **Behavior:** non-destructive release creation. **Redaction:** actor metadata only.

#### `horcrux_releases_update`
- **Input:** `{ id: string (1..160), revision: int >=1, releasedOn: string (1..40), availability: "unavailable" | "preview" | "limited" | "generally_available" | "retired", title: string (3..160), summary: string (10..2000), highlights: string[] (min 1, each <=500), category: string (1..80), maturity: string (1..80), evidenceReference: string (1..500), statusNote: string (1..500), published?: boolean, reason: string (10..500) }`.
- **Behavior:** non-destructive release update guarded by `revision`.

#### `horcrux_waitlist_list`
- **Input:** `{}`.
- **Behavior:** read-only waitlist list. **Redaction:** personal data masked.

#### `horcrux_waitlist_export_csv`
- **Input:** `{}`.
- **Behavior:** read-only; streams CSV text plus the `/admin/horcrux/waitlist/export` URL. **Redaction:** export output stays out of reports and logs.

### Guarded Horcrux tools (6)

Call with the critical parameters and omit `confirmationToken` to preview; repeat with `confirmationToken` to execute.

#### `horcrux_store_move_to_starter`
- **Input:** `{ storeId: string (1..160), workingSet?: "selected", workingSetRevision: string (1..160), productIds?: string[], memberIds?: string[], courierIds?: string[], confirmationToken?: string }`.
- **Behavior:** guarded move of a store to the starter plan; preview shows the transition analysis and working set. **Redaction:** owner personal data masked.

#### `horcrux_billing_decide_claim`
- **Input:** `{ claimId: string (1..160), decision: "verified" | "rejected", expectedAmountPoisha: int >=0, expectedDestination: string (1..200), reason?: string (1..500), resolution?: string (<=400), exactAmountConfirmed?: boolean, destinationConfirmed?: boolean, confirmationToken?: string }`.
- **Behavior:** guarded claim decision. The server re-loads the live claim on preview **and** execute. `verified` requires `exactAmountConfirmed: true` AND `destinationConfirmed: true` plus an exact match on the live `amount_poisha` and `liveDestination` (`banglaQr.destination` for `bangla_qr`, else `payment_method`). `rejected` requires a non-empty `reason` and allows `liveDestination === null` for `bangla_qr` when the destination is unverifiable. **Redaction:** destination and claimant personal data masked in reports.

#### `horcrux_feedback_merge`
- **Input:** `{ id: string (1..160), revision: int >=1, requestId: string (1..160), requestRevision: int >=0, mergeTarget: string (1..200), reason: string (10..500), confirmationToken?: string }`.
- **Behavior:** guarded feedback merge guarded by `revision` and `requestRevision`. **Redaction:** reporter personal data masked.

#### `horcrux_operations_action`
- **Input:** `{ action: <one of 23 actions below>, confirmationToken?: string, ...action-specific fields }`.
- **Behavior:** guarded for the 13 actions listed below; unguarded for the 10 actions listed below. **Redaction:** secret values and personal data never returned.

#### `horcrux_releases_retire`
- **Input:** `{ id: string (1..160), revision: int >=1, reason: string (10..500), confirmationToken?: string }`.
- **Behavior:** guarded release retirement guarded by `revision`.

#### `horcrux_waitlist_delete`
- **Input:** `{ id: string (1..160), confirmationToken?: string }`.
- **Behavior:** guarded deletion of non-accepted waitlist rows only; accepted rows cannot be deleted (the guard rejects the call and must never be bypassed). **Redaction:** personal data masked.

### `horcrux_operations_action` actions (23 total: 13 guarded, 10 unguarded)

#### Guarded actions (13, require two-step preview + confirmation)

Omit `confirmationToken` to preview, then repeat with the same `action` and action-specific fields plus `confirmationToken` to execute.

- `revokeStarterReview`
- `completeStarterReview`
- `quarantineCustomStorefront`
- `revokeCustomStorefront`
- `recoverCustomStorefrontRevocation`
- `recoverCustomStorefrontQuarantine`
- `createCompliance`
- `declareIncident`
- `publishIncident`
- `containIncident`
- `recoverIncident`
- `reopenIncident`
- `decideCompliance`

#### Unguarded actions (10, execute directly, no confirmation token)

- `attestStarterReview`
- `measureStarterSupport`
- `measureStarterCost`
- `attestStarterCourtesy`
- `intakeCustomStorefrontVulnerability`
- `transitionCustomStorefrontVulnerability`
- `runCustomStorefrontRecoveryDrill`
- `runStorefrontSandboxProof`
- `runStorefrontSandboxAttestation`
- `retryProvisioning`

## Guarded Surface Summary

- **9 guarded tools across both families:** `studio_onboarding_delete`, `studio_referral_delete`, `studio_chat_delete`, `horcrux_store_move_to_starter`, `horcrux_billing_decide_claim`, `horcrux_feedback_merge`, `horcrux_operations_action`, `horcrux_releases_retire`, `horcrux_waitlist_delete`.
- **13 guarded `horcrux_operations_action` actions and 10 unguarded `horcrux_operations_action` actions** as listed above.
- Total catalog: 3 resources, 15 Studio tools (12 unguarded + 3 guarded) and 24 Horcrux bridge tools (18 unguarded + 6 guarded), for 39 tools.
