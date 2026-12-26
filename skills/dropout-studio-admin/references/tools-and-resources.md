# Tools and Resources Catalog

Reference for `dropout-studio-admin`. Catalogs the 3 read-only resources, the 15 Studio tools and the 24 Horcrux bridge tools exposed by the admin MCP server. All inputs are validated fail-closed; invalid arguments return a tool result with `isError: true`.

## Shared Conventions

- **Bounds and enums:** bounds are written as `min..max`; examples include `1..300`, `1..100`, `1..160`, `1..1024`, `1..500`, `1..2000`. Strings marked `<=N` accept at most N characters. Optional fields end with `?`. Enum fields accept only the exact string values listed for that field.
- **Pagination:** list tools accept an opaque `cursor` (1..300 characters, or as noted) and return one page with a next cursor. `page` is an integer `>= 1`; `limit` on `studio_chat_get` is an integer `1..500` (default 500). `studio_onboarding_list` returns 100 rows per page.
- **Confirmation:** the 9 guarded tools across both families and the 13 guarded `horcrux_operations_action` actions are previewed by calling the tool with its critical parameters and **omit `confirmationToken`**; the server runs `loadPreview` and returns `requiresConfirmation: true`, `tool`, `preview`, `confirmationToken`, `expiresAt` (Unix epoch milliseconds integer), `confirmationAccepted: false`. Execute within `300_000` ms with identical critical parameters, the same `X-Admin-Operator`, and `confirmationToken`. There is no `preview` parameter. See `references/connection-and-auth.md` for the full protocol and all 8 failure reasons.
- **`loadPreview` live-reload split:** 5 guarded tools load live state in `loadPreview`: `studio_onboarding_delete` (loads submission, asset keys and proposal key), `studio_referral_delete` (loads the referral row), `studio_chat_delete` (loads conversation title and `messageCount`), `horcrux_billing_decide_claim` (loads the live claim and `banglaQr.destination` at both preview and execute) and `horcrux_waitlist_delete` (loads the waitlist row and verifies non-accepted). The other 4 guarded tools (`horcrux_store_move_to_starter`, `horcrux_feedback_merge`, `horcrux_operations_action`, `horcrux_releases_retire`) echo caller-supplied `criticalParams` in `loadPreview` without calling Horcrux, so read live state beforehand (`horcrux_store_get`, `horcrux_feedback_list`, `horcrux_operations_get`, `horcrux_releases_list`) to obtain current revisions, transition analysis and detect drift.
- **Revisions:** mutating Horcrux tools and `horcrux_operations_action` carry the current record `revision` (integer `>= 1`), `requestRevision` (`int >= 0` for feedback publication/merge), `workingSetRevision` (`string 1..160` for store working sets) or `expectedRevision` (`int >= 1` for incident and storefront recovery actions). A stale revision fails; re-read the record before retrying. Studio tools address records by `id`/`key` without a revision field.
- **Redaction:** server-side redaction applies only to referral payout fields (`bkashPhone`, `bankAccountNumber`, `bankBeneficiaryName`, `bankName`, `bankDistrict`, `bankBranch`, `wiseTag`) via `redactReferralRow` in `studio_referral_list` and `studio_referral_get` when `includePayoutDetails` is not `true`; `studio_referral_export_csv` requires the literal boolean `includePayoutDetails: true`. Studio onboarding, referral and chat tools return raw customer emails, phones, names, submissions and chat messages from D1, and delete previews carry the loaded row (`studio_referral_delete` includes `email`/`fullName`; `horcrux_waitlist_delete` includes `id`, `email`, `source` and `status`); redact customer PII client-side before writing reports or logs. Secret values and credentials are never returned; asset metadata, attachment metadata and exports return protected or encoded URLs, never raw binary or secret content.
- **Horcrux re-authentication:** any Horcrux bridge tool may return `{ "requiresReauth": true, "returnTo": "/admin/horcrux/..." }` when recent-auth has expired. Stop, ask the operator to re-authorize at `returnTo`, wait for confirmation, then retry once.

## Resources (3, read-only)

| URI | MIME | Contents and redaction |
| --- | --- | --- |
| `studio://admin/overview` | `application/json` | Invokes `studio_overview_get`: live aggregate snapshot of queues, counts and alerts. No customer PII or secrets. |
| `studio://admin/horcrux/shell` | `application/json` | Invokes `horcrux_shell_get`: badges and recent-auth expiry metadata. NOT markdown documentation; never executes commands or reveals credentials. |
| `studio://admin/connection-guide` | `text/markdown` | Static connection and guardrail guide: endpoint, Bearer auth, operator header default `support@dropoutstudio.co`, rate limits, 256 KiB body cap, error matrix and confirmation protocol. |

List resources with the MCP method `resources/list` and read one with `resources/read`. An unknown resource URI returns JSON-RPC `-32602`; a failed resource read returns `-32603`. Resource reads never mutate state and never require confirmation.

## Studio Tools (15 total: 12 unguarded, 3 guarded)

### Unguarded Studio tools (12)

#### `studio_overview_get`
- **Input:** `{}`.
- **Behavior:** read-only, idempotent aggregate overview. **Redaction:** aggregates only; no customer PII or secrets.

#### `studio_onboarding_list`
- **Input:** `{ cursor?: string (1..300) }`.
- **Behavior:** read-only, 100 rows per page. **Redaction:** returns raw customer emails, phones, names and submissions from D1; redact customer PII client-side before reports or logs.

#### `studio_onboarding_get`
- **Input:** `{ id: string (1..100) }`.
- **Behavior:** read-only; returns `submission`, `markdown`, `proposalPrompt`, `proposalDocument`. **Redaction:** raw applicant PII and submission content; redact client-side before reports or logs.

#### `studio_onboarding_update_status`
- **Input:** `{ id: string (1..100), status: "new" | "contacted" | "onboarded" | "declined" }`.
- **Behavior:** non-destructive, idempotent status change. Records in `incomplete` status are non-editable and must not be forced into another status. **Redaction:** returns only `{ updated: true, id, status }`; no row or PII fields.

#### `studio_onboarding_export_csv`
- **Input:** `{}`.
- **Behavior:** read-only, injection-safe CSV export; CSV cells are sanitized against formula injection. **Redaction:** CSV contains raw customer PII; redact client-side before sharing and never paste raw rows into reports or logs.

#### `studio_referral_list`
- **Input:** `{ cursor?: string (1..300) }`.
- **Behavior:** read-only list. **Redaction:** referral payout fields (`bkashPhone`, `bankAccountNumber`, `bankBeneficiaryName`, `bankName`, `bankDistrict`, `bankBranch`, `wiseTag`) are redacted server-side by `redactReferralRow`; other customer fields remain raw and must be redacted client-side.

#### `studio_referral_get`
- **Input:** `{ id: string (1..100), includePayoutDetails?: boolean }`.
- **Behavior:** read-only record detail. **Redaction:** referral payout fields are redacted server-side by `redactReferralRow` unless the literal `includePayoutDetails: true` is passed; other customer PII stays raw and must be redacted client-side.

#### `studio_referral_update_status`
- **Input:** `{ id: string (1..100), status: "new" | "contacted" | "converted" | "paid" | "declined" }`.
- **Behavior:** non-destructive, idempotent status change. **Redaction:** returns only `{ updated: true, id, status }`; no row or PII fields.

#### `studio_referral_export_csv`
- **Input:** `{ includePayoutDetails: true }`.
- **Behavior:** read-only CSV export that requires the literal boolean `includePayoutDetails: true`; missing, `false` or string values are rejected. **Redaction:** the export contains payout details and raw customer PII; redact client-side and keep both out of logs and reports.

#### `studio_chat_list`
- **Input:** `{ cursor?: string (1..300) }`.
- **Behavior:** read-only conversation list. **Redaction:** returns raw customer emails, names and conversation previews from D1; redact customer PII client-side.

#### `studio_chat_get`
- **Input:** `{ id: string (1..100), limit?: int (1..500, default 500) }`.
- **Behavior:** read-only; returns `conversation`, `messages`, `truncated`, `totalCount`. When `truncated` is true, older messages were dropped beyond `limit`; never act on a truncated transcript without acknowledging the gap. **Redaction:** returns raw participant emails, names and message content; redact client-side before reports or logs.

#### `studio_asset_metadata`
- **Input:** `{ key: string (1..1024) }`.
- **Behavior:** read-only asset metadata plus an encoded `/admin/assets/...` URL. **Redaction:** never returns raw binary or signed credentials.

### Guarded Studio tools (3)

Call with the critical parameters and omit `confirmationToken` to preview; repeat with `confirmationToken` to execute.

#### `studio_onboarding_delete`
- **Input:** `{ id: string (1..100), confirmationToken?: string }`.
- **Behavior:** guarded deletion. `loadPreview` loads the submission, asset keys and proposal key. Deletes R2 assets and the proposal PDF before the D1 row; if R2 deletion fails, the D1 row is left intact (dependency failure reported as an `isError: true` tool result). **Redaction:** preview may include raw applicant PII; redact client-side.

#### `studio_referral_delete`
- **Input:** `{ id: string (1..100), confirmationToken?: string }`.
- **Behavior:** guarded deletion. `loadPreview` loads the referral row; the preview includes `email`/`fullName`, so redact customer PII client-side. **Redaction:** payout fields redacted server-side; other customer PII raw.

#### `studio_chat_delete`
- **Input:** `{ id: string (1..100), confirmationToken?: string }`.
- **Behavior:** guarded deletion of a chat conversation. `loadPreview` loads the conversation title and `messageCount`. **Redaction:** preview carries raw conversation metadata; redact client-side before reports.

## Horcrux Bridge Tools (24 total: 18 unguarded, 6 guarded)

Bridge note: any Horcrux bridge tool may return `{ "requiresReauth": true, "returnTo": "/admin/horcrux/..." }` if recent-auth expired. Stop, ask the operator to re-authorize, then retry once. Redaction rules apply to every output.

### Unguarded Horcrux tools (18)

#### `horcrux_shell_get`
- **Input:** `{}`.
- **Behavior:** read-only; returns shell badges and recent-auth expiry metadata (not markdown docs).

#### `horcrux_home_get`
- **Input:** `{}`.
- **Behavior:** read-only; returns the home summary, attention items and recent events; redact customer PII client-side.

#### `horcrux_search`
- **Input:** `{ query: string (1..100) }`.
- **Behavior:** read-only; returns rewritten `/admin/horcrux/...` destinations.

#### `horcrux_stores_list`
- **Input:** `{ query?: string (<=100), page?: int >=1 }`.
- **Behavior:** read-only store search and pagination. **Redaction:** do not assume server-side masking; redact owner PII client-side.

#### `horcrux_store_get`
- **Input:** `{ storeId: string (1..160) }`.
- **Behavior:** read-only; returns store detail, transition analysis and starter policy. **Redaction:** do not assume server-side masking; redact owner PII client-side.

#### `horcrux_billing_list`
- **Input:** `{ filter?: string (<=80), page?: int >=1 }`.
- **Behavior:** read-only billing workspace: payment claims, history, subscriptions, overdue stores and `banglaQr.destination` for claim verification. **Redaction:** returns claim details; redact claimant PII client-side and keep destinations out of reports.

#### `horcrux_feedback_list`
- **Input:** `{ q?: string (<=100), triage?: string (<=80), type?: string (<=80), page?: int >=1, id?: string (<=160) }`.
- **Behavior:** read-only feedback list or single-record lookup. **Redaction:** do not assume server-side masking; redact reporter PII client-side.

#### `horcrux_feedback_triage`
- **Input:** `{ id: string (1..160), revision: int >=1, triageState: string (1..80), internalNote?: string (<=2000), reason: string (10..500) }`.
- **Behavior:** non-destructive triage update guarded by `revision`. **Redaction:** internal notes stay admin-only; redact reporter PII client-side.

#### `horcrux_feedback_publication`
- **Input:** `{ id: string (1..160), revision: int >=1, requestRevision: int >=0, lifecycle: string (1..80), publicTitle?: string (<=120), publicDescription?: string (<=1000), publicUpdate?: string (<=1000), published?: boolean, changelogUrl?: string (<=500), releaseId?: string (<=160), reason: string (10..500) }`.
- **Behavior:** non-destructive publication update guarded by `revision` and `requestRevision`. **Redaction:** redact reporter PII client-side.

#### `horcrux_feedback_github_sync`
- **Input:** `{ id: string (1..160), revision: int >=1, action: "push" | "reject", reason: string (10..500) }`.
- **Behavior:** non-destructive GitHub sync decision guarded by `revision`. **Redaction:** GitHub tokens and repository payloads never echoed; redact reporter PII client-side.

#### `horcrux_feedback_export_info`
- **Input:** `{}`.
- **Behavior:** read-only; returns metadata for the protected `/admin/horcrux/feedback/export` tar URL.

#### `horcrux_feedback_attachment_info`
- **Input:** `{ attachmentId: string (1..160) }`.
- **Behavior:** read-only; returns attachment metadata plus a protected URL, never raw binary.

#### `horcrux_operations_get`
- **Input:** `{ sandboxProofRun?: string (1..160) }`.
- **Behavior:** read-only; returns incidents, security state and the starter review workspace. **Redaction:** do not assume server-side masking; redact personal data client-side.

#### `horcrux_releases_list`
- **Input:** `{}`.
- **Behavior:** read-only release list with revisions.

#### `horcrux_releases_create`
- **Input:** `{ publicKey: string (regex ^[a-z0-9][a-z0-9-]{2,140}$), releasedOn: string (1..40), availability: "unavailable" | "preview" | "limited" | "generally_available" | "retired", title: string (3..160), summary: string (10..2000), highlights: string[] (min 1, each 1..500), category: string (1..80), maturity: string (1..80), evidenceReference: string (1..500), statusNote: string (1..500), published?: boolean, reason: string (10..500) }`.
- **Behavior:** non-destructive release creation. **Redaction:** actor metadata only.

#### `horcrux_releases_update`
- **Input:** `{ id: string (1..160), revision: int >=1, releasedOn: string (1..40), availability: "unavailable" | "preview" | "limited" | "generally_available" | "retired", title: string (3..160), summary: string (10..2000), highlights: string[] (min 1, each 1..500), category: string (1..80), maturity: string (1..80), evidenceReference: string (1..500), statusNote: string (1..500), published?: boolean, reason: string (10..500) }`.
- **Behavior:** non-destructive release update guarded by `revision`.

#### `horcrux_waitlist_list`
- **Input:** `{}`.
- **Behavior:** read-only waitlist list. **Redaction:** returns raw waitlist rows with `id`, `email`, `source` and `status` (no `fullName`); redact customer PII client-side.

#### `horcrux_waitlist_export_csv`
- **Input:** `{}`.
- **Behavior:** read-only; streams CSV text plus the `/admin/horcrux/waitlist/export` URL. **Redaction:** export output contains raw customer PII and stays out of reports and logs; redact client-side.

### Guarded Horcrux tools (6)

Call with the critical parameters and omit `confirmationToken` to preview; repeat with `confirmationToken` to execute.

#### `horcrux_store_move_to_starter`
- **Input:** `{ storeId: string (1..160), workingSet?: "selected", workingSetRevision: string (1..160), productIds?: string[], memberIds?: string[], courierIds?: string[], confirmationToken?: string }`.
- **Behavior:** guarded move of a store to the starter plan. `loadPreview` echoes caller-supplied `criticalParams` without calling Horcrux, so read `horcrux_store_get` beforehand to confirm live transition analysis and `workingSetRevision`. **Redaction:** redact owner PII client-side.

#### `horcrux_billing_decide_claim`
- **Input:** `{ claimId: string (1..160), decision: "verified" | "rejected", expectedAmountPoisha: int >=0, expectedDestination: string (1..200), reason?: string (1..500), resolution?: string (<=400), exactAmountConfirmed?: boolean, destinationConfirmed?: boolean, confirmationToken?: string }`.
- **Behavior:** guarded claim decision. `loadPreview` loads the live claim and `banglaQr.destination` on preview **and** execute. `verified` requires `exactAmountConfirmed: true` AND `destinationConfirmed: true` plus an exact match on the live `amount_poisha` and `liveDestination` (`banglaQr.destination` for `bangla_qr`, else `payment_method`). `rejected` requires a non-empty `reason` and allows `liveDestination === null` for `bangla_qr` when the destination is unverifiable; `expectedDestination` must still be a non-empty string `1..200` for Zod validation. **Redaction:** redact destination and claimant PII client-side in reports.

#### `horcrux_feedback_merge`
- **Input:** `{ id: string (1..160), revision: int >=1, requestId: string (1..160), requestRevision: int >=0, mergeTarget: string (1..200), reason: string (10..500), confirmationToken?: string }`.
- **Behavior:** guarded feedback merge guarded by `revision` and `requestRevision`. `loadPreview` echoes caller-supplied `criticalParams` without calling Horcrux, so read `horcrux_feedback_list` beforehand to confirm the live revision. **Redaction:** redact reporter PII client-side.

#### `horcrux_operations_action`
- **Input:** `{ action: <one of 23 actions below>, confirmationToken?: string, ...action-specific fields }`.
- **Behavior:** guarded for the 13 actions listed below; unguarded for the 10 actions listed below. `loadPreview` echoes caller-supplied `criticalParams` without calling Horcrux, so read `horcrux_operations_get` beforehand for live revisions and state; for `horcrux_operations_action`, `payload.tool` is the constant `"horcrux_operations_action"` and `action` is inside `criticalParams`. **Redaction:** secret values are never returned; redact customer PII client-side.

#### `horcrux_releases_retire`
- **Input:** `{ id: string (1..160), revision: int >=1, reason: string (10..500), confirmationToken?: string }`.
- **Behavior:** guarded release retirement guarded by `revision`. `loadPreview` echoes caller-supplied `criticalParams` without calling Horcrux, so read `horcrux_releases_list` beforehand to confirm the live revision.

#### `horcrux_waitlist_delete`
- **Input:** `{ id: string (1..160), confirmationToken?: string }`.
- **Behavior:** guarded deletion of non-accepted waitlist rows only; accepted rows cannot be deleted (the guard rejects the call and must never be bypassed). `loadPreview` loads the waitlist row and verifies non-accepted; the preview includes the row (`id`, `email`, `source`, `status`; no `fullName`). **Redaction:** redact customer PII client-side.

### `horcrux_operations_action` actions (23 total: 13 guarded, 10 unguarded)

All action-specific fields are optional in the advertised tool schema (`operationsActionInputSchema`), but the handler enforces the discriminated `operationsActionSchema` union at call time. `reason` where listed is a string `10..500`; `createCompliance` and `retryProvisioning` do not take `reason`.

#### Shared enums and reference fields

- `storefrontReasonCode`: `"incident" | "critical_vulnerability" | "malicious_artifact" | "provenance_failure"`
- `severity`: `"low" | "moderate" | "high" | "critical"`
- `vulnerabilityState`: `"received" | "triaged" | "contained" | "resolved"`
- `complianceCategory`: `"prohibited_commerce" | "copyright" | "trademark" | "privacy" | "consumer_complaint" | "security"`
- `complianceDecision`: `"dismiss" | "confirm" | "uphold" | "clear"`
- `incidentAudience`: `"targeted" | "all"`
- `incidentCapability`: `"cart" | "checkout" | "payment" | "orders" | "inventory" | "courier" | "provisioning" | "billing" | "destructive"`
- `incidentCheck`: `"tenant_isolation" | "core_reads" | "money_stock" | "idempotency" | "tombstones" | "inventory_authority" | "r2" | "audit"`
- `safeReference` / `emailReference`: string `8..160`, regex `/^[A-Za-z0-9][A-Za-z0-9:._/-]+$/`
- `reason` (where present): string `10..500`

#### Guarded actions (13, require two-step preview + confirmation)

Omit `confirmationToken` to preview, then repeat with the same `action` and action-specific fields plus `confirmationToken` to execute.

| Action | Required and optional fields |
| --- | --- |
| `revokeStarterReview` | `id` (1..160), `tenantId` (1..160), `reason` |
| `completeStarterReview` | `reportId` (1..160), `reason` |
| `quarantineCustomStorefront` | `tenantId` (1..160), `buildId?` (1..160), `reasonCode` (enum `storefrontReasonCode`), `reason` |
| `revokeCustomStorefront` | `kind` (enum `"artifact"` / `"dependency"`), `tenantId?` (1..160), `identifier` (1..160), `affectedBuildIds?` (<=16000), `reasonCode` (enum `storefrontReasonCode`), `reason` |
| `recoverCustomStorefrontRevocation` | `revocationId` (1..160), `reason` |
| `recoverCustomStorefrontQuarantine` | `tenantId` (1..160), `expectedRevision` (int >=1), `buildId` (1..160), `reason` |
| `createCompliance` | `tenantReference` (1..128), `category` (enum `complianceCategory`), `emailReference` (8..160, `safeReference` regex); no `reason` |
| `declareIncident` | `detectedAt` (1..80), `audience` (enum `incidentAudience`), `capability` (non-empty array of enum `incidentCapability`), `tenantId?` (string[]), `title` (10..120), `message` (20..1000), `reason`, `confirmation?` (1..160) |
| `publishIncident` | `id` (1..160), `expectedRevision` (int >=1), `title` (10..120), `message` (20..1000), `reason` |
| `containIncident` | `id` (1..160), `expectedRevision` (int >=1), `title` (10..120), `message` (20..1000), `reason` |
| `recoverIncident` | `reason` |
| `reopenIncident` | `id` (1..160), `expectedRevision` (int >=1), `title` (10..120), `message` (20..1000), `reason`, `check` (non-empty array of enum `incidentCheck`), `rpoSeconds` (int 0..60), `coreRtoSeconds` (int 0..14400), `noncriticalRtoSeconds` (int 0..86400) |
| `decideCompliance` | `id` (1..160), `decision` (enum `complianceDecision`), `reason` |

#### Unguarded actions (10, execute directly, no confirmation token)

| Action | Required and optional fields |
| --- | --- |
| `attestStarterReview` | `id?` (1..160), `tenantId` (1..160), `days` (int 1..180), `reason` |
| `measureStarterSupport` | `key` (1..160), `tenantId` (1..160), `caseId` (1..160), `fromAt` (1..80), `untilAt` (1..80), `activeSeconds` (int 1..28800), `source` (enum `"operator_timer"` / `"operator_work_log"`), `reason` |
| `measureStarterCost` | `key` (1..160), `tenantId` (1..160), `resourceEventId` (1..420), `fromAt` (1..80), `untilAt` (1..80), `amountMinor` (int >=0), `currency` (enum `"BDT"` / `"USD"`), `statementReference` (1..160), `reason` |
| `attestStarterCourtesy` | `key` (1..160), `tenantId` (1..160), `reason` |
| `intakeCustomStorefrontVulnerability` | `component` (1..160), `affectedVersion` (1..160), `severity` (enum `severity`), `safeReference` (8..160, `safeReference` regex), `reason` |
| `transitionCustomStorefrontVulnerability` | `id` (1..160), `from` (enum `vulnerabilityState`), `to` (enum `vulnerabilityState`), `reason` |
| `runCustomStorefrontRecoveryDrill` | `reason` |
| `runStorefrontSandboxProof` | `runId` (1..160), `reason` |
| `runStorefrontSandboxAttestation` | `runId?` (1..160), `reason`, `confirmation?` (1..160) |
| `retryProvisioning` | `id` (1..160); no `reason` |

## Guarded Surface Summary

- **9 guarded tools across both families:** `studio_onboarding_delete`, `studio_referral_delete`, `studio_chat_delete`, `horcrux_store_move_to_starter`, `horcrux_billing_decide_claim`, `horcrux_feedback_merge`, `horcrux_operations_action`, `horcrux_releases_retire`, `horcrux_waitlist_delete`.
- **13 guarded `horcrux_operations_action` actions and 10 unguarded `horcrux_operations_action` actions** as listed above.
- Total catalog: 3 resources, 15 Studio tools (12 unguarded + 3 guarded) and 24 Horcrux bridge tools (18 unguarded + 6 guarded), for 39 tools.
