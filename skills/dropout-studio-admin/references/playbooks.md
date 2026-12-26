# Operational Playbooks

Reference for `dropout-studio-admin`. Every runbook follows the same order: read live state and redact customer PII client-side, preview the guarded change by omitting `confirmationToken`, execute with the one-time token, then re-read to verify. Never skip a preview or reuse a token.

## 1. Bangla QR Pro Claims

### Verify and approve a claim

1. **Read the billing workspace:** call `horcrux_billing_list` (optional `filter` `<=80` chars, `page >= 1`). Payment claims expose the live `amount_poisha` and `banglaQr.destination`; treat the listing as an index and confirm live values in the preview.
2. **Check recent auth:** if any Horcrux tool returns `{ "requiresReauth": true, "returnTo": "/admin/horcrux/..." }`, stop and follow the re-authentication recovery below.
3. **Preview:** call `horcrux_billing_decide_claim` with `claimId`, `decision: "verified"`, `expectedAmountPoisha` equal to the live `amount_poisha`, `expectedDestination` equal to the live destination shown in the preview (`banglaQr.destination` for `bangla_qr` claims, `payment_method` otherwise), `exactAmountConfirmed: true`, `destinationConfirmed: true`, optional `reason` (`1..500`) and `resolution` (`<=400`), and **omit `confirmationToken`**. `loadPreview` loads the live claim (read-only) and returns `requiresConfirmation: true` with the live claim preview, `confirmationToken` and `expiresAt` (Unix epoch milliseconds).
4. **Verify the live values before executing:** the claim is approvable only when the preview's live `amount_poisha` exactly matches `expectedAmountPoisha`, the live `liveDestination` / `banglaQr.destination` exactly matches `expectedDestination`, and the operator has independently confirmed both the exact amount and the destination. If anything differs, do not execute; report the mismatch and re-preview with corrected values.
5. **Execute:** call `horcrux_billing_decide_claim` again within `300_000` ms with the identical critical fields, the same `X-Admin-Operator`, and the returned `confirmationToken` (no `confirmationToken` on the preview call). The server re-loads the live claim on execute too and requires the same exact match; success returns `{ "executed": true, "tool": "horcrux_billing_decide_claim", ... }`.
6. **Verify:** re-read `horcrux_billing_list` and confirm the claim is `verified` with the expected status and report client-side-redacted details only.

If a live value differs from the claim, stop and do not approve; report the mismatch. A confirmation failure returns HTTP `200` with a fresh preview (`requiresConfirmation: true`, `confirmationAccepted: false`, `confirmationError: <reason>`); recover per the failure table below, never by retrying the same token.

### Reject a claim

1. **Read the billing workspace:** call `horcrux_billing_list` to locate the claim and its live `amount_poisha` and `banglaQr.destination`.
2. **Preview:** call `horcrux_billing_decide_claim` with `claimId`, `decision: "rejected"`, `expectedAmountPoisha`, `expectedDestination`, a **non-empty `reason`** (`1..500`), optional `resolution`, and omit `confirmationToken`.
3. **Unverifiable destination:** when the live destination cannot be verified for a `bangla_qr` claim, the server allows the live destination to be `null` (`liveDestination === null`); a rejected decision still requires a non-empty `reason`. `expectedDestination` must still be a non-empty string (`1..200`) to pass Zod input validation even when `liveDestination` is `null`.
4. **Execute and verify:** repeat the same critical fields with the returned `confirmationToken`, then re-read `horcrux_billing_list` to confirm the claim is `rejected`. Never leave `reason` empty and never reuse a token after a failed confirmation.

## 2. Studio Onboarding, Referrals, Chat and Assets

Studio onboarding, referral and chat tools return raw customer emails, phones, names, submissions and chat messages from D1; redact customer PII client-side before writing reports or logs. Only referral payout fields (`bkashPhone`, `bankAccountNumber`, `bankBeneficiaryName`, `bankName`, `bankDistrict`, `bankBranch`, `wiseTag`) are redacted server-side by `redactReferralRow`, in `studio_referral_list` and `studio_referral_get` when `includePayoutDetails` is not `true`.

### Onboarding

1. Call `studio_onboarding_list` with `cursor` (`1..300`); the list returns 100 rows per page. Fetch details with `studio_onboarding_get` (`id` `1..100`), which returns `submission`, `markdown`, `proposalPrompt` and `proposalDocument`.
2. **Status updates are unguarded and non-destructive:** call `studio_onboarding_update_status` with `id` and `status` one of `new`, `contacted`, `onboarded`, `declined`. Records in `incomplete` status are **non-editable**: do not attempt to force an incomplete submission into another status; wait for the applicant to complete and resubmit.
3. **CSV export:** call `studio_onboarding_export_csv` with `{}` for an injection-safe CSV. CSV contains raw customer PII; redact client-side and never paste rows into reports or logs.
4. **Guarded delete:** preview `studio_onboarding_delete` by omitting `confirmationToken` with `id`; `loadPreview` loads the submission, asset keys and proposal key. Inspect the preview, execute with the returned token, then re-read. Deletion removes R2 assets and the proposal PDF **before** deleting the D1 row; if R2 deletion fails, the D1 row is left intact and the tool returns an `isError: true` result. Report the dependency failure and retry from a fresh preview after storage recovers.

### Referrals

1. Read with `studio_referral_list` (`cursor` `1..300`), then `studio_referral_get` (`id`, optional `includePayoutDetails`). Referral payout fields are redacted server-side unless the literal boolean `includePayoutDetails: true` is passed; other customer PII stays raw. Only request payout details when the task requires them and redact customer PII client-side before reports or logs.
2. **Status updates are unguarded and non-destructive:** call `studio_referral_update_status` with `id` and `status` one of `new`, `contacted`, `converted`, `paid`, `declined`.
3. **CSV export:** call `studio_referral_export_csv` with **`includePayoutDetails: true`** as a literal boolean; missing, `false` or string values are rejected. Keep payout details and raw customer PII out of logs and reports.
4. **Guarded delete:** preview `studio_referral_delete` by omitting `confirmationToken` with `id`; `loadPreview` loads the referral row and the preview includes `email`/`fullName`, so redact client-side. Execute with the returned token within `300_000` ms, then re-read.

### Chat support

1. Read with `studio_chat_list` (`cursor` `1..300`), then `studio_chat_get` with `{ id, limit? }` (`limit` `1..500`, default 500). Both return raw customer PII; redact client-side.
2. `studio_chat_get` returns `conversation`, `messages`, `truncated` and `totalCount`. When `truncated` is true, the returned messages are incomplete compared with `totalCount`; never answer from a truncated transcript, re-read with the largest allowed `limit`, and report any remaining truncation instead of guessing.
3. **Guarded delete:** preview `studio_chat_delete` by omitting `confirmationToken` with `id`; `loadPreview` loads the conversation title and `messageCount`. Execute with the returned token, then re-read the conversation list to verify deletion.

### Assets

1. Call `studio_asset_metadata` with `key` (`1..1024`). It returns asset metadata plus an encoded `/admin/assets/...` URL, never raw binary and never signed credentials.
2. Do not print asset bytes or credentials in reports. Asset removal outside onboarding deletion is not exposed as a Studio tool; report the limitation instead of inventing a call.

## 3. Horcrux Store Move to Starter

1. Read the shell and home first: `horcrux_shell_get` (badges and recent-auth expiry) and `horcrux_home_get` (attention items). If any call returns `{ "requiresReauth": true, "returnTo": "/admin/horcrux/..." }`, stop and follow the re-authentication recovery below.
2. Find the store with `horcrux_stores_list` (`query?` `<=100`, `page >= 1`) and read it with `horcrux_store_get` (`storeId` `1..160`) for store detail, transition analysis and starter policy. Record `storeId`, `workingSetRevision` (not `revision`) and the working set; inspect the live transition analysis here because the preview does not call Horcrux.
3. **Preview:** call `horcrux_store_move_to_starter` omitting `confirmationToken` with `storeId`, optional `workingSet: "selected"`, the current `workingSetRevision`, and optional `productIds`, `memberIds` and `courierIds` lists. `loadPreview` echoes caller-supplied `criticalParams` without calling Horcrux, so it does not show live transition analysis; compare the echoed fields against the live `horcrux_store_get` read and re-read if state may have drifted.
4. **Execute:** repeat the identical critical parameters with the returned `confirmationToken` within `300_000` ms.
5. **Verify:** re-read `horcrux_store_get` and `horcrux_stores_list` to confirm the starter plan and updated revision. Report client-side-redacted owner details only.

## 4. Feedback Triage, Publication, GitHub Sync and Merge

1. **Read:** call `horcrux_feedback_list` with optional `q` (`<=100`), `triage` (`<=80`), `type` (`<=80`), `page >= 1` and `id` (`<=160`). Use `horcrux_feedback_export_info` for protected export tar URL metadata and `horcrux_feedback_attachment_info` for attachment metadata and a protected URL, never raw binary.
2. **Triage (non-destructive, unguarded):** call `horcrux_feedback_triage` with `id`, current `revision`, `triageState`, optional `internalNote` (`<=2000`) and `reason` (`10..500`). Re-read to capture the new revision.
3. **Publication (non-destructive, unguarded):** call `horcrux_feedback_publication` with `id`, `revision`, `requestRevision >= 0`, `lifecycle`, optional `publicTitle` (`<=120`), `publicDescription` (`<=1000`), `publicUpdate` (`<=1000`), `published`, `changelogUrl` (`<=500`), `releaseId` (`<=160`), and `reason` (`10..500`).
4. **GitHub sync (non-destructive, unguarded):** call `horcrux_feedback_github_sync` with `id`, `revision`, `action` one of `push` or `reject`, and `reason` (`10..500`).
5. **Merge (guarded):** read `horcrux_feedback_list` immediately before previewing to capture the live `revision` and `requestRevision`; `loadPreview` echoes caller-supplied `criticalParams` without calling Horcrux. Preview `horcrux_feedback_merge` by omitting `confirmationToken` with `id`, `revision`, `requestId`, `requestRevision >= 0`, `mergeTarget` (`1..200`) and `reason` (`10..500`); execute with the returned token within `300_000` ms, then re-read the feedback record to confirm the new revision.
6. Redact reporter and customer PII client-side throughout; never skip a revision check or reuse an earlier token.

## 5. Operations, Incidents, Compliance and Starter Reviews

### Operations workspace

1. Read with `horcrux_operations_get` (optional `sandboxProofRun` `1..160`) for incidents, security state and the starter review workspace; pair with `horcrux_home_get` and `horcrux_search` (`query` `1..100`).
2. **`horcrux_operations_action` unguarded actions (10, execute directly):** `attestStarterReview`, `measureStarterSupport`, `measureStarterCost`, `attestStarterCourtesy`, `intakeCustomStorefrontVulnerability`, `transitionCustomStorefrontVulnerability`, `runCustomStorefrontRecoveryDrill`, `runStorefrontSandboxProof`, `runStorefrontSandboxAttestation`, `retryProvisioning`.
3. **`horcrux_operations_action` guarded actions (13, preview then execute):** `revokeStarterReview`, `completeStarterReview`, `quarantineCustomStorefront`, `revokeCustomStorefront`, `recoverCustomStorefrontRevocation`, `recoverCustomStorefrontQuarantine`, `createCompliance`, `declareIncident`, `publishIncident`, `containIncident`, `recoverIncident`, `reopenIncident`, `decideCompliance`. `loadPreview` echoes caller-supplied `criticalParams` without calling Horcrux, so re-read `horcrux_operations_get` immediately before previewing to obtain live revisions and state. For each, call with `action` and its action-specific fields while omitting `confirmationToken`, inspect the preview and compare against the live read, then repeat with the identical fields and the returned token.

### Incidents and custom storefronts

1. Declare and publish an incident with the guarded `declareIncident` and `publishIncident` actions; contain, recover or reopen only with the guarded `containIncident`, `recoverIncident` and `reopenIncident` actions. Each uses `expectedRevision` from the live `horcrux_operations_get` read where listed in the action schema.
2. Quarantine, revoke and recover a custom storefront only through the guarded `quarantineCustomStorefront`, `revokeCustomStorefront`, `recoverCustomStorefrontRevocation` and `recoverCustomStorefrontQuarantine` actions.
3. Vulnerability intake, transitions, recovery drills, sandbox proof/attestation and `retryProvisioning` are unguarded; re-read `horcrux_operations_get` after each action to verify state.

### Compliance

1. Read the compliance workspace and starter review context via `horcrux_operations_get`.
2. Create a compliance case with the guarded `createCompliance` action (preview by omitting `confirmationToken`, execute with the token, then re-read).
3. Decide a case with the guarded `decideCompliance` action; preview first, verify the case fields, execute with the token, then re-read `horcrux_operations_get`.

### Starter reviews

1. Read the starter review workspace with `horcrux_operations_get` and inspect badges with `horcrux_shell_get`.
2. Use the guarded `completeStarterReview` or `revokeStarterReview` actions for review decisions (preview then execute). Use the unguarded `attestStarterReview`, `measureStarterSupport`, `measureStarterCost` and `attestStarterCourtesy` actions for supporting checks.
3. Redact customer and applicant PII client-side in reports and re-read after every action.

## 6. Releases and Waitlist

### Horcrux releases

1. Read with `horcrux_releases_list`.
2. Create or update with the unguarded non-destructive `horcrux_releases_create` and `horcrux_releases_update`; `publicKey` must match `^[a-z0-9][a-z0-9-]{2,140}$`, `availability` is one of `unavailable`, `preview`, `limited`, `generally_available`, `retired`, and `highlights` has at least one entry of `1..500` characters each. Updates carry the current `revision`.
3. **Retire (guarded):** read `horcrux_releases_list` immediately before previewing to capture the live `revision`; `loadPreview` echoes caller-supplied `criticalParams` without calling Horcrux. Preview `horcrux_releases_retire` by omitting `confirmationToken` with `id`, `revision` and `reason` (`10..500`); execute with the returned token, then re-read `horcrux_releases_list`.

### Horcrux waitlist

1. Read with `horcrux_waitlist_list`; the list returns raw waitlist rows with `id`, `email`, `source` and `status` (no `fullName`). Export with `horcrux_waitlist_export_csv`, which streams CSV text plus the `/admin/horcrux/waitlist/export` URL. Redact customer PII client-side and keep exported data out of reports and logs.
2. **Guarded delete with non-accepted guard:** preview `horcrux_waitlist_delete` by omitting `confirmationToken` with `id` (`1..160`); `loadPreview` loads the waitlist row, verifies non-accepted and includes the row (`id`, `email`, `source`, `status`; no `fullName`) in the preview. Only non-accepted rows may be deleted; accepted rows cannot be deleted, so the guard rejects the call and must never be bypassed. Execute with the returned token within `300_000` ms, then re-read.

## 7. Failure and Edge Recovery

| Condition | What you see | Recovery |
| --- | --- | --- |
| Horcrux re-authentication needed | `{ "requiresReauth": true, "returnTo": "/admin/horcrux/..." }` from any Horcrux bridge tool | Stop, tell the operator to re-authorize at `returnTo`, wait for confirmation, then retry the call once. Never loop retries or ask for credentials. |
| Revision conflict | Tool result `isError: true` naming the stale `revision`, `requestRevision` or `expectedRevision` | Re-read the record live, summarize what changed, and retry with the current revision. Never reuse an old token. |
| Rate limited | HTTP `429` with `Retry-After` seconds (120 calls per 60 seconds per operator) | Wait the full `Retry-After` (plus small jitter); if still limited, stop and report. Never hammer the endpoint. |
| Authentication rate limit | HTTP `429` after 20 auth failures in 15 minutes per IP (`cf-connecting-ip`) | Stop immediately, verify `ADMIN_MCP_TOKEN` configuration, and wait out the window; do not guess tokens. |
| Expired confirmation token | HTTP `200` fresh preview with `confirmationError: "expired"` (TTL `300_000` ms elapsed) | Re-read live state and run a fresh preview; never reuse the expired token. |
| Replayed confirmation token | HTTP `200` fresh preview with `confirmationError: "replay"`; the server skips `loadPreview` and echoes `criticalParams` | Treat the operation as already executed, live re-read to confirm the applied state, and preview only if a new change is still needed. |
| Malformed or tampered token | HTTP `200` fresh preview with `confirmationError: "malformed"` or `"signature"` | Discard the token, preview again (omit `confirmationToken`) and pass the returned token unchanged. Never edit token contents. |
| Wrong tool, digest or operator on token | `confirmationError: "tool"`, `"digest"` or `"operator"`. `tool` only fires across two different MCP tool names; reusing a `horcrux_operations_action` token for a different action fails with `digest` because `payload.tool` stays the constant `horcrux_operations_action`. A non-allowlisted `X-Admin-Operator` returns HTTP `403` operator mismatch. | Preview with the intended tool, corrected critical parameters, and the correct `X-Admin-Operator` header; never spoof another operator. |
| Unconfigured server or replay protection | HTTP `503` `Admin MCP is not configured.` when `ADMIN_MCP_TOKEN` is unset or shorter than 32 characters at auth, or an MCP tool result `isError: true` with text `Admin MCP is not configured.` or `Confirmation replay protection is not configured.` when the secret is short or `RATE_LIMIT` KV is unbound (internal confirmation failure value `not_configured`) | Fail closed: report that `ADMIN_MCP_TOKEN` is unconfigured or `RATE_LIMIT` KV is unbound; the operator must configure `ADMIN_MCP_TOKEN` with `wrangler secret put ADMIN_MCP_TOKEN` and bind `RATE_LIMIT`. This never appears as a fresh preview with `confirmationError: "not_configured"`; never retry as if it were transient. |
| Oversized request | HTTP `413` above 262144 bytes (256 KiB) with plain JSON `{ "error": "Request body is too large." }` | Reduce the payload, lower the page/limit, narrow fields or split the operation; never remove guard fields to shrink the body. |
| Unauthorized or invalid request | HTTP `401`, `400`, `403`, `405`, `415`, or JSON-RPC `-32601`, `-32602`, `-32603` (all JSON-RPC `-32603` errors return HTTP `200`) | Fix the token, operator header, HTTP method, content type, method name or arguments. Use the exact plain-JSON transport error body to identify the cause (for example `{ "error": "Method not allowed. Use POST." }`). Do not retry unchanged. |
| Tool validation or runtime failure | MCP tool result with `isError: true` and a text explanation | Read the explanation, correct the input or precondition, and re-read live state before retrying. Keep the safe state intact (for example, a failed R2/PDF delete leaves the D1 row intact). |
| Truncated data | `truncated: true` on `studio_chat_get` or a list cursor | Re-read with the maximum allowed `limit` or next `cursor` before deciding; never act on incomplete data. |
