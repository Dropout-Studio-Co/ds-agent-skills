# Operational Playbooks

Reference for `dropout-studio-admin`. Every runbook follows the same order: read live state with redaction, preview the guarded change, confirm with the one-time token, then re-read to verify. Never skip a preview or reuse a token.

## 1. Bangla QR Pro Claims

### Verify and approve a claim

1. **List the queue:** call `studio_list_bangla_qr_claims` with `status: "pending"` (or `"under_review"`), `limit` up to 50, and page with `cursor`. Treat the masked summaries as an index only.
2. **Live re-read:** call `studio_get_bangla_qr_claim` with `claimId`, `live: true` and `includeDestination: true`. This forces a live re-read of the payment record. Record `revision`, `amount_poisha`, and `liveVerification`.
3. **Verify the live values:** the claim is approvable only when all of these hold:
   - the live `liveVerification.amount_poisha` matches the claim's `amount_poisha`;
   - the live `liveVerification.banglaQr.destination` is present and matches the recorded payout destination;
   - `liveVerification.liveDestination` is present and agrees with `banglaQr.destination`;
   - the operator has independently confirmed the exact amount and the destination.
4. **Preview:** call `studio_approve_bangla_qr_claim` with `preview: true`, `claimId`, `expectedRevision` from the live read, literal booleans `exactAmountConfirmed: true` and `destinationConfirmed: true`, `liveAmountPoisha` equal to the live `amount_poisha`, `liveDestination` equal to the live `banglaQr.destination`, and an optional `reason`. Inspect the preview digest and expiry; nothing mutates yet.
5. **Confirm:** repeat the same critical fields with the returned `confirmationToken` and without `preview: true`. Confirm only when the digest matches the previewed values.
6. **Verify:** call `studio_get_bangla_qr_claim` live again and confirm status `approved` and the new revision. Report redacted details only (last 4 of the destination, masked claimant).

If a live value differs from the claim, stop and do not approve; report the mismatch and re-read once after the payment settles.

### Reject a claim

1. **Live re-read:** call `studio_get_bangla_qr_claim` with `live: true` and `includeDestination: true`.
2. **Preview:** call `studio_reject_bangla_qr_claim` with `preview: true`, `claimId`, `expectedRevision`, a non-empty `reason` (1..500 chars), and `liveDestination`.
3. **Unverifiable destination:** when the live destination cannot be verified (for example the upstream record is missing), pass explicit `liveDestination: null`; a rejected decision still requires a non-empty `reason`.
4. **Confirm and verify:** confirm with the matching `confirmationToken`, then live re-read to confirm status `rejected` and the new revision. Never leave `reason` empty and never reuse a preview token after a failed confirmation.

## 2. Studio Onboarding, Referrals, Chat and Assets

### Onboarding

1. Call `studio_list_onboarding` with an optional `status`, `limit` in `1..50` and `cursor`.
2. Treat `incomplete` applications as **non-editable**: they carry `statusEditable: false` and `studio_update_onboarding` returns `not_allowed` for them. Do not attempt to force an incomplete record into review; wait for the applicant to submit instead.
3. For editable records (`submitted`, `in_review`, `approved`, `rejected`), preview `studio_update_onboarding` with `applicationId`, `expectedRevision`, the new `status` and `notes`; confirm with the matching token, then re-read.

### Referrals

1. Read with `studio_list_operations` using `kind: "referral"` and the optional referral `status`.
2. Preview `studio_update_referral` with `referralId`, `expectedRevision`, `action` (`approve | reject | void | note`), optional `rewardAmountPoisha` only with `approve`, and a non-empty `reason`.
3. Confirm and re-read; masked referral PII stays masked in the report.

### Chat support

1. Read with `studio_list_operations` using `kind: "chat_session"`. Messages arrive truncated to the newest 20 with `messagesTruncated: true` and `nextMessageCursor` when older messages exist.
2. When `messagesTruncated` is true, page with `messageCursor` (returned as `nextMessageCursor`) until the context needed for the reply is complete; never answer from a truncated transcript.
3. Preview `studio_reply_chat` with `sessionId`, `expectedRevision`, `body` (1..4000 chars) and optional `closeSession: true`; confirm, then re-read the session.

### Assets

1. Read with `studio_list_operations` using `kind: "asset"`. Signed URLs are never returned.
2. Preview `studio_delete_asset` with `assetId`, `expectedRevision`, the exact `r2ObjectKey`, the `pdfObjectKey` when a PDF exists, and a non-empty `reason`.
3. Confirm and verify. Deletion order is enforced: R2 objects and any PDF are deleted first, and the D1 row is deleted only after both storage deletions succeed. If R2 or PDF deletion fails, the server returns `dependency_failed` and the D1 row remains; report the failure and retry after the storage issue is resolved with a fresh preview.

### Payouts CSV

1. Preview `studio_export_payouts_csv` with `from`, `to` (window up to 366 days), the literal boolean `includePayoutDetails: true` (string `"true"`, omitted or `false` is rejected with `invalid_input`), and optional `currency` (`BDT` or `USD`).
2. Confirm with the token. The preview shows only row count and digest; confirm returns a short-lived CSV download reference and `expiresAt`.
3. Never print payout details, account numbers or the CSV contents in reports or logs.

## 3. Horcrux Store Move to Starter

1. Check `horcrux_bridge_status`; if it returns `requiresReauth: true`, stop and follow the re-authentication recovery below before any read or write.
2. Read the store from `horcrux_get_service` and any open starter review from `horcrux_list_starter_reviews`. Record the store `storeId` and `revision`.
3. Preview `horcrux_operations_action` with `action: "move_store_to_starter"`, `storeId`, `expectedRevision`, optional `effectiveAt` within 30 days, and a non-empty `reason`. Confirm the preview shows the current plan and intended effective time.
4. Confirm with the `confirmationToken`, then re-read the store and starter review list to verify the plan change and new revision. Report masked owner details only.

## 4. Feedback Triage, Publication, GitHub Sync and Merge

1. Read with `studio_list_feedback` and select the record's `feedbackId` and `revision`.
2. For each step, preview `studio_publish_feedback` with `preview: true`, `feedbackId`, `expectedRevision`, the `action` and a non-empty `reason`:
   - `triage` moves `new` to `triaged`;
   - `publish` moves `triaged` to `published`;
   - `sync_github` moves `published` to `synced` and requires `githubIssueNumber` (>= 1);
   - `merge` moves `synced` to `closed` or `merged` state, requires `githubIssueNumber` and the 40-lowercase-hex `mergeSha`;
   - `close` closes a feedback item without further publication.
3. Confirm each step with its token and re-read the feedback item for the new revision. Never skip states or reuse an earlier token; reporter PII stays masked throughout.

## 5. Operations, Incidents, Compliance and Starter Reviews

### Alerts and incidents

1. Read with `horcrux_list_alerts` / `horcrux_get_alert` and `horcrux_list_incidents` / `horcrux_get_incident`.
2. Unguarded actions need no preview: `acknowledge_alert`, `resolve_alert`, `snooze_alert`, `add_incident_note`, `assign_incident`, `update_incident_status`, `refresh_service_health`, `invalidate_cache`, `pause_schedule` and `resume_schedule` through `horcrux_operations_action`.
3. Guarded actions need preview and confirmation: `restart_service`, `scale_service`, `rollback_deployment`, `deploy_release`, `promote_release`, `set_feature_flag`, `update_config`, `rotate_secret`, `run_job`, `cancel_job` and `resume_job`. Preview, verify bounds (`replicas` 1..20, `rolloutPercentage` 0..100), confirm with the token, and re-read.

### Compliance cases

1. Read with `horcrux_list_compliance_cases`.
2. Preview `horcrux_operations_action` with `action: "resolve_compliance_case"`, `caseId`, `expectedRevision`, `resolution` (`cleared | escalated | actioned`) and `reason` (1..2000 chars; `escalated` requires at least 20 chars).
3. Confirm, then re-read the case. Keep PII masked in all reports.

### Starter reviews

1. Read with `horcrux_list_starter_reviews`; use `horcrux_list_starter_reviews` status filters (`pending | in_review | approved | rejected`) and page with `cursor`.
2. Review evidence using `horcrux_get_service` and `horcrux_list_audit_events`; apply store plan changes only through the guarded `move_store_to_starter` playbook above.

## 6. Releases and Waitlist

### Studio releases and waitlist

1. Read with `studio_list_operations` (`kind: "release"` or `kind: "waitlist"`).
2. Preview `studio_manage_release` with `kind`, `targetId`, `expectedRevision`, `action` (`publish | update | delete`), optional `status` (for `update` only) and a non-empty `reason`.
3. **Non-accepted delete guard:** deleting a waitlist entry is allowed only when its current status is not `accepted` (`pending`, `invited` or `rejected`). A delete on an `accepted` entry fails `not_allowed`; never try to bypass it — use the supported lifecycle instead.
4. Confirm and re-read the item. For releases, verify `publish` sets status `published` and archived releases cannot be republished without an `update`.

### Horcrux releases and deployments

1. Read with `horcrux_list_releases` / `horcrux_get_release` and `horcrux_list_deployments` / `horcrux_get_deployment`.
2. Preview `deploy_release`, `promote_release` or `rollback_deployment`; verify environment and release values, confirm with the token, and re-read the release and deployment state.

## 7. Failure and Edge Recovery

| Condition | What you see | Recovery |
| --- | --- | --- |
| Horcrux re-authentication needed | `requiresReauth: true` payload or `requires_reauth` tool error | Stop, tell the operator which Horcrux session needs re-authorization, wait for confirmation, then retry the read once. Never loop retries or ask for credentials. |
| Revision conflict | Tool error `revision_conflict` with `currentRevision` | Re-read the record live, summarize what changed, and preview again with the new `expectedRevision`. Never reuse the old token. |
| Rate limited | HTTP `429` with `Retry-After` seconds | Wait the full `Retry-After` (plus small jitter); if still limited, stop and report. Never hammer the endpoint. |
| Authentication rate limit | HTTP `429` after 20 auth failures in 15 minutes per IP (`cf-connecting-ip`) | Stop immediately, verify `ADMIN_MCP_TOKEN` configuration, and wait out the window; do not guess tokens. |
| Expired confirmation token | Confirmation failure `expired` (TTL `300_000` ms elapsed) | Re-read live state and run a fresh preview; never reuse the expired token. |
| Replayed confirmation token | Confirmation failure `replay`; server rejects before `loadPreview` runs | Treat the operation as already executed, live re-read to confirm the applied state, and preview only if a new change is still needed. |
| Malformed or tampered token | Confirmation failure `malformed` or `signature` | Discard the token, preview again and pass the returned token unchanged. Never edit token contents. |
| Wrong tool or operator on token | Confirmation failure `tool` or `operator` (HTTP `403` operator mismatch) | Preview with the intended tool and the correct `X-Admin-Operator` header; never spoof another operator. |
| Critical parameter changed | Confirmation failure `digest` | Re-inspect the difference and re-preview with the corrected critical parameters. |
| Unconfigured confirmation | HTTP `503` with reason `not_configured` | Fail closed and report that the signing secret is unconfigured; the operator must configure it. Never retry as if it were transient. |
| Oversized request | HTTP `413` above 262144 bytes | Reduce the payload, lower `limit`, narrow fields or split the operation; never remove guard fields to shrink the body. |
| Unauthorized or invalid request | HTTP `401`, `400`, `405`, `415` or JSON-RPC `-32601`/`-32602` | Fix the token, operator header, HTTP method, content type, method name or parameters. Do not retry unchanged. |
| Dependency failure | Tool error `dependency_failed` (for example R2/PDF deletion before the D1 row delete) | Keep the safe state, report the failing dependency, and retry from a fresh preview after it recovers. |
| Truncated data | `truncated: true`, `messagesTruncated: true` or `notesTruncated: true` | Page with `nextCursor` / `nextMessageCursor` before deciding; never act on incomplete data. |
