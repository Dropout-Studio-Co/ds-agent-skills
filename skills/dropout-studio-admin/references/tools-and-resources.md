# Tools and Resources Catalog

Reference for `dropout-studio-admin`. Catalogs the 3 read-only resources, the 15 Studio tools and the 24 Horcrux bridge tools exposed by the admin MCP server. All inputs are validated fail-closed; unknown fields are rejected.

## Shared Conventions

- **Pagination:** every `list_*` tool accepts `limit` in `1..50` (Horcrux log/query and audit reads use the tighter bounds noted per tool), defaults to `20`, and accepts an opaque `cursor` of at most 512 characters. Responses include `items`, `nextCursor` (string or `null`) and `truncated` (boolean).
- **Revisions:** every mutating tool or action accepts `expectedRevision` (integer >= 1) and returns the new `revision`. A mismatch returns tool error `revision_conflict` with `currentRevision`; re-read before repairing.
- **Confirmation:** the 9 guarded Studio tools and 13 guarded `horcrux_operations_action` actions accept `preview: true` for a two-step preview plus `confirmationToken` with `preview` omitted or `false` for execution. Critical parameters are the fields marked **critical** below; the confirmation digest covers only critical parameters.
- **Redaction:** personal data (email, phone, name, payout destination) is masked by default; secret values and config secrets are always `"***"`; signed asset URLs are never returned; audit and log lines strip tokens, cookies and auth headers. Reports use redacted values only.
- **Bounds:** strings and arrays have explicit maximum lengths; integer fields reject non-integers and out-of-range values with `invalid_input`.

## Resources (3, read-only)

| URI | MIME | Contents and redaction |
| --- | --- | --- |
| `studio://admin/overview` | `application/json` | Live snapshot of queue depths, counts and recent operational alerts across claims, onboarding, referrals, chat, assets, feedback, operations, releases and waitlist. Aggregate only: no emails, phone numbers, names, payout destinations or secrets. |
| `studio://admin/horcrux/shell` | `text/markdown` | Read-only guide to the Horcrux bridge shell surface: supported read tools, `requiresReauth` behavior, redaction rules and safety boundaries. Never executes commands or reveals credentials. |
| `studio://admin/connection-guide` | `text/markdown` | Operator connection guide: endpoint, Bearer auth, operator header default `support@dropoutstudio.co`, rate limits, 256 KiB body cap, error matrix and confirmation protocol. |

Resources are read with the MCP `resources/read` method and listed with `resources/list`. Unknown URIs return JSON-RPC `-32002` resource not found. Resource reads never mutate state and never require confirmation.

## Studio Tools (15: 6 reads, 9 guarded)

### Read tools (6, unguarded)

#### `studio_get_overview`
- **Input:** `sections?` array subset of `claims | onboarding | referrals | chat | assets | feedback | operations | releases | waitlist` (max 9, default all); `since?` ISO-8601 date/time within the last 90 days.
- **Output:** per-section counts, queue depths, oldest pending timestamps and `generatedAt`. **Redaction:** aggregates only; no personal data or secrets.

#### `studio_list_bangla_qr_claims`
- **Input:** `status?` enum `pending | under_review | approved | rejected`; `limit` `1..50`; `cursor?` <= 512 chars; `query?` <= 120 chars.
- **Output:** claim summaries `{ claimId, status, revision, amount_poisha, createdAt, claimantMasked }`. **Redaction:** claimant email/phone and destination masked; `includeDestination` is not accepted on list.

#### `studio_get_bangla_qr_claim`
- **Input:** `claimId` required 1..64 chars; `live?` boolean default `true` (forced live re-read cannot be disabled without explicit `live: false`, which marks output `stale: true`); `includeDestination?` boolean default `false`.
- **Output:** `{ claimId, status, revision, amount_poisha, claimedAt, liveVerification: { amount_poisha, banglaQr: { destinationMasked | destination }, liveDestination (string or null), checkedAt } }`.
- **Redaction:** claimant PII masked; `liveVerification.banglaQr.destination` and `liveDestination` are returned in full only when `includeDestination: true`, required for approval verification.

#### `studio_list_onboarding`
- **Input:** `status?` enum `draft | incomplete | submitted | in_review | approved | rejected`; `limit` `1..50`; `cursor?` <= 512 chars; `query?` <= 120 chars.
- **Output:** `{ applicationId, status, statusEditable, revision, applicantMasked, updatedAt, documents: [{ kind, present }] }`. **Redaction:** applicant email, phone and documents metadata masked; `statusEditable` is always `false` for `incomplete` records.

#### `studio_list_feedback`
- **Input:** `status?` enum `new | triaged | published | synced | closed`; `limit` `1..50`; `cursor?` <= 512 chars; `query?` <= 120 chars.
- **Output:** `{ feedbackId, status, revision, title, bodyPreview (<= 280 chars), reporterMasked, githubIssue: { number, state } | null, updatedAt }`. **Redaction:** reporter name and email masked.

#### `studio_list_operations`
- **Input:** `kind` required enum `referral | chat_session | asset | incident | compliance_case | starter_review | release | waitlist`; `status?` enum restricted to the selected kind's valid statuses; `limit` `1..50`; `cursor?` <= 512 chars; `messageCursor?` <= 512 chars (accepted only for `chat_session`); `query?` <= 120 chars.
- **Kind statuses:** `referral`: `pending | approved | rejected | void`; `chat_session`: `open | waiting | closed | escalated`; `asset`: `active | deleting | deleted | failed`; `incident`: `open | acknowledged | monitoring | resolved`; `compliance_case`: `open | reviewing | escalated | cleared | closed`; `starter_review`: `pending | in_review | approved | rejected`; `release`: `draft | scheduled | published | archived`; `waitlist`: `pending | invited | accepted | rejected`.
- **Output:** kind-specific redacted records with `revision`; `chat_session` items include messages truncated to the newest 20 messages, `messagesTruncated: true` and `nextMessageCursor` when older messages exist; `asset` items never include signed URLs; **redaction** masks participant PII, payout destinations and document contents.

### Guarded Studio tools (9)

Each guarded tool has **critical** parameters feeding the canonical digest; call with `preview: true` first. Non-critical fields (`preview`, `confirmationToken`) never enter the digest.

#### `studio_approve_bangla_qr_claim`
- **Input:** `claimId` required 1..64 chars; `expectedRevision` required >= 1; `exactAmountConfirmed` required literal boolean `true`; `destinationConfirmed` required literal boolean `true`; `liveAmountPoisha` required integer >= 0 matching the live `amount_poisha`; `liveDestination` required string 1..256 chars matching live `banglaQr.destination`; `reason?` <= 500 chars; `preview?` boolean; `confirmationToken?`.
- **Critical:** `claimId`, `expectedRevision`, `exactAmountConfirmed`, `destinationConfirmed`, `liveAmountPoisha`, `liveDestination`, `reason`.
- **Behavior:** server re-reads live claim; any mismatch or false confirmation returns `invalid_input` or `conflict`. **Redaction:** response returns destination masked and payout details masked.

#### `studio_reject_bangla_qr_claim`
- **Input:** `claimId` required 1..64 chars; `expectedRevision` required >= 1; `reason` required non-empty 1..500 chars; `liveDestination?` string 1..256 chars or explicit `null` (allowed when the live destination is unverifiable); `preview?`; `confirmationToken?`.
- **Critical:** `claimId`, `expectedRevision`, `reason`, `liveDestination`.
- **Behavior:** live re-read occurs; blank `reason` fails `invalid_input`. **Redaction:** response and audit mask destination and claimant PII.

#### `studio_update_onboarding`
- **Input:** `applicationId` required 1..64 chars; `expectedRevision` required >= 1; `status` required enum `submitted | in_review | approved | rejected`; `notes?` <= 2000 chars; `preview?`; `confirmationToken?`.
- **Critical:** `applicationId`, `expectedRevision`, `status`, `notes`.
- **Behavior:** records with non-editable `incomplete` status fail `not_allowed`; approve/reject require `notes` non-empty. **Redaction:** applicant PII masked in preview and result.

#### `studio_update_referral`
- **Input:** `referralId` required 1..64 chars; `expectedRevision` required >= 1; `action` required enum `approve | reject | void | note`; `rewardAmountPoisha?` integer `0..100000000` (allowed only with `approve`); `reason` required non-empty 1..500 chars; `preview?`; `confirmationToken?`.
- **Critical:** `referralId`, `expectedRevision`, `action`, `rewardAmountPoisha`, `reason`. **Redaction:** referrer and referee PII masked.

#### `studio_reply_chat`
- **Input:** `sessionId` required 1..64 chars; `expectedRevision` required >= 1; `body` required non-empty 1..4000 chars; `closeSession?` boolean default `false`; `preview?`; `confirmationToken?`.
- **Critical:** `sessionId`, `expectedRevision`, `body`, `closeSession`.
- **Behavior:** chat transcripts are read before replying; `messagesTruncated: true` requires paging with `nextMessageCursor` first. **Redaction:** participant PII masked and transcript previews truncate to 280 chars.

#### `studio_delete_asset`
- **Input:** `assetId` required 1..64 chars; `expectedRevision` required >= 1; `r2ObjectKey` required 1..512 chars matching the record; `pdfObjectKey?` 1..512 chars matching the record when a PDF exists; `reason` required non-empty 1..500 chars; `preview?`; `confirmationToken?`.
- **Critical:** `assetId`, `expectedRevision`, `r2ObjectKey`, `pdfObjectKey`, `reason`.
- **Behavior:** deletion order is fixed: R2 objects and any PDF object are deleted first; only after both succeed is the D1 row deleted. A storage deletion failure returns `dependency_failed` and leaves the D1 row intact. **Redaction:** signed URLs are never returned.

#### `studio_export_payouts_csv`
- **Input:** `from` required ISO-8601 date/time; `to` required ISO-8601 date/time (window `1 s..366 days`, `from < to`); `includePayoutDetails` required literal boolean `true` (missing, `false`, `"true"` or other values fail `invalid_input`); `currency?` enum `BDT | USD` default `BDT`; `preview?`; `confirmationToken?`.
- **Critical:** `from`, `to`, `includePayoutDetails`, `currency`.
- **Behavior:** preview returns row count and digest only, with no payout values; confirm returns the CSV download reference and `expiresAt` (<= 300 s). **Redaction:** payout details never appear in audit logs, previews or reports; only the literal `includePayoutDetails: true` selects the detailed CSV.

#### `studio_publish_feedback`
- **Input:** `feedbackId` required 1..64 chars; `expectedRevision` required >= 1; `action` required enum `triage | publish | sync_github | merge | close`; `githubIssueNumber?` integer >= 1 (required for `sync_github` and `merge`); `mergeSha?` 40 lowercase hex chars (required for `merge`); `reason` required non-empty 1..500 chars; `preview?`; `confirmationToken?`.
- **Critical:** `feedbackId`, `expectedRevision`, `action`, `githubIssueNumber`, `mergeSha`, `reason`.
- **Behavior:** actions advance `new -> triaged -> published -> synced -> closed`; skip or regress fails `conflict`. **Redaction:** reporter PII masked; GitHub token and repository payload never echoed.

#### `studio_manage_release`
- **Input:** `kind` required enum `release | waitlist`; `targetId` required 1..64 chars; `expectedRevision` required >= 1; `action` required enum `publish | update | delete`; `status?` enum `draft | scheduled | published | archived` for `release` and `pending | invited | accepted | rejected` for `waitlist` (`update` only); `reason` required non-empty 1..500 chars; `preview?`; `confirmationToken?`.
- **Critical:** `kind`, `targetId`, `expectedRevision`, `action`, `status`, `reason`.
- **Behavior:** `delete` on a waitlist entry with status `accepted` fails `not_allowed` (non-accepted delete guard); only `pending`, `invited` or `rejected` entries may be deleted. **Redaction:** waitlist PII masked.

## Horcrux Bridge Tools (24: 23 reads plus `horcrux_operations_action`)

All Horcrux bridge tools share the `requiresReauth` contract: a `requiresReauth: true` payload or `requires_reauth` tool error means the operator must re-authorize the upstream Horcrux session; stop and retry once only after confirmation. Secret values, tokens, cookies, env values and credentials are always redacted.

### Read and diagnostic tools (23, unguarded)

| Tool | Inputs (bounds and enums) | Output and redaction |
| --- | --- | --- |
| `horcrux_bridge_status` | none | `{ connected, requiresReauth, reauthUrl?, latencyMs, checkedAt }`; no credentials. |
| `horcrux_list_services` | `environment?` enum `staging \| production`; `status?` enum `healthy \| degraded \| outage \| unknown`; `limit` `1..50`; `cursor?` | Service summaries; no env or secret values. |
| `horcrux_get_service` | `serviceId` required 1..64 chars | Service detail with revision; env values redacted. |
| `horcrux_list_deployments` | `serviceId?` 1..64; `environment?` `staging \| production`; `status?` `queued \| running \| succeeded \| failed \| rolled_back`; `limit` `1..50`; `cursor?` | Deployment summaries; commit author email masked. |
| `horcrux_get_deployment` | `deploymentId` required 1..64 chars | Deployment detail with revision; author PII masked. |
| `horcrux_list_releases` | `environment?` `staging \| production`; `status?` `draft \| scheduled \| active \| superseded \| rolled_back`; `limit` `1..50`; `cursor?` | Release summaries with revision. |
| `horcrux_get_release` | `releaseId` required 1..64 chars | Release detail with revision and changelog preview (<= 1000 chars). |
| `horcrux_list_incidents` | `status?` `open \| acknowledged \| monitoring \| resolved`; `severity?` `sev1 \| sev2 \| sev3 \| sev4`; `limit` `1..50`; `cursor?` | Incident summaries with revision; reporter PII masked. |
| `horcrux_get_incident` | `incidentId` required 1..64 chars | Incident detail, notes truncated to 20 most recent, `notesTruncated` flag. |
| `horcrux_list_alerts` | `status?` `firing \| acknowledged \| resolved \| snoozed`; `severity?` `sev1 \| sev2 \| sev3 \| sev4`; `limit` `1..50`; `cursor?` | Alert summaries with revision. |
| `horcrux_get_alert` | `alertId` required 1..64 chars | Alert detail with revision and labels redacted of PII. |
| `horcrux_list_metrics` | `serviceId?` 1..64; `metric` required enum `latency_p50 \| latency_p95 \| latency_p99 \| error_rate \| request_rate \| cpu_utilization \| memory_utilization`; `windowMinutes` `1..1440` default 60; `stepSeconds?` `10..3600` | Timestamped points, capped at 200 points (`truncated` flag). |
| `horcrux_query_logs` | `serviceId` required 1..64; `level?` `debug \| info \| warn \| error \| fatal`; `sinceMinutes` `1..1440` default 15; `limit` `1..200` default 50; `query?` <= 200 chars | Log lines with tokens, cookies, auth headers and emails redacted; lines truncated at 2000 chars. |
| `horcrux_list_feature_flags` | `environment?` `staging \| production`; `limit` `1..50`; `cursor?` | Flag summaries with revision, enabled state and rollout percentage. |
| `horcrux_get_feature_flag` | `flagKey` required 1..100 chars | Flag detail with revision and rules. |
| `horcrux_list_config` | `scope` required enum `service \| platform`; `limit` `1..50`; `cursor?` | Config metadata with revision; secret-looking keys show `"***"`. |
| `horcrux_get_config` | `scope` required `service \| platform`; `configKey` required 1..100 chars | Config entry with revision; secret values always `"***"`. |
| `horcrux_list_secret_metadata` | `limit` `1..50`; `cursor?` | Metadata only: `{ name, version, lastRotatedAt }`; zero secret values. |
| `horcrux_list_jobs` | `status?` `queued \| running \| succeeded \| failed \| cancelled \| paused`; `limit` `1..50`; `cursor?` | Job summaries with revision. |
| `horcrux_get_job` | `jobId` required 1..64 chars | Job detail and redacted log tail (<= 2000 chars). |
| `horcrux_list_audit_events` | `actor?` valid operator email 1..254; `action?` <= 100 chars; `sinceMinutes` `1..10080` default 60; `limit` `1..100` default 50; `cursor?` | Metadata-only audit events; no bodies or tokens. |
| `horcrux_list_compliance_cases` | `status?` `open \| reviewing \| escalated \| cleared \| closed`; `limit` `1..50`; `cursor?` | Case summaries with revision; PII masked. |
| `horcrux_list_starter_reviews` | `status?` `pending \| in_review \| approved \| rejected`; `limit` `1..50`; `cursor?` | Starter review summaries with revision, store reference and PII masked. |

### `horcrux_operations_action`

- **Input:** `action` required enum of the 23 actions below; per-action fields in `params` (flat object, bounded as listed); `expectedRevision` required >= 1 for all 13 guarded actions and rejected for the 10 unguarded actions; `preview?` and `confirmationToken?` accepted only for guarded actions.
- **Output:** `{ action, applied, targetId, revision, changed: [...], warnings: [...] }`; behavior details in the per-action entries.
- **Critical parameters (guarded actions):** `action`, `targetId` or the named record ID, `expectedRevision`, `reason`, plus each action's change fields listed below.

#### Guarded actions (13, require two-step preview + confirmation)

| Action | Fields and bounds | Behavior and redaction |
| --- | --- | --- |
| `restart_service` | `serviceId` 1..64; `force?` boolean default false; `reason` 1..500; `expectedRevision` | Restarts one service; `force` only when health is stuck. |
| `scale_service` | `serviceId` 1..64; `replicas` integer `1..20`; `reason` 1..500; `expectedRevision` | Changes replica count; bounds fail outside `1..20`. |
| `rollback_deployment` | `deploymentId` 1..64; `targetReleaseId?` 1..64; `reason` 1..500; `expectedRevision` | Rolls back a deployment to the prior or named release. |
| `deploy_release` | `releaseId` 1..64; `environment` enum `staging \| production`; `reason` 1..500; `expectedRevision` | Deploys a release to one environment. |
| `promote_release` | `releaseId` 1..64; `fromEnvironment` literal `staging`; `toEnvironment` literal `production`; `reason` 1..500; `expectedRevision` | Promotes the verified staging release to production. |
| `set_feature_flag` | `flagKey` 1..100; `enabled` boolean; `rolloutPercentage` integer `0..100`; `reason` 1..500; `expectedRevision` | Updates flag state and rollout; `rolloutPercentage` must be 0 when disabled. |
| `update_config` | `scope` enum `service \| platform`; `configKey` 1..100; `value` <= 4096 chars; `reason` 1..500; `expectedRevision` | Rejects secret-like keys with `not_allowed`; config values redacted in reports. |
| `rotate_secret` | `secretName` 1..100; `reason` 1..500; `expectedRevision` | Rotates a secret; returns metadata only, never values. |
| `run_job` | `jobId` 1..64; `parameters?` JSON object <= 2048 serialized bytes; `reason` 1..500; `expectedRevision` | Starts a job run; parameters redacted if secret-like. |
| `cancel_job` | `jobId` 1..64; `reason` 1..500; `expectedRevision` | Cancels a queued or running job. |
| `resume_job` | `jobId` 1..64; `reason` 1..500; `expectedRevision` | Resumes a paused job. |
| `move_store_to_starter` | `storeId` 1..64; `effectiveAt?` ISO-8601 within 30 days; `reason` 1..500; `expectedRevision` | Moves a Horcrux store onto the starter plan; preview shows `storeId`, current plan, `effectiveAt` and revision. Store owner PII masked. |
| `resolve_compliance_case` | `caseId` 1..64; `resolution` enum `cleared \| escalated \| actioned`; `reason` 1..2000; `expectedRevision` | Resolves a compliance case; `escalated` requires `reason` >= 20 chars. PII masked. |

#### Unguarded actions (10, no preview or token)

| Action | Fields and bounds | Behavior and redaction |
| --- | --- | --- |
| `acknowledge_alert` | `alertId` 1..64; `note?` <= 500 | Marks an alert acknowledged; reversible and idempotent. |
| `resolve_alert` | `alertId` 1..64; `resolution` enum `resolved \| false_positive \| suppressed`; `note?` <= 500 | Records the resolution. |
| `snooze_alert` | `alertId` 1..64; `durationMinutes` integer `5..1440`; `note?` <= 500 | Snoozes for a bounded duration. |
| `add_incident_note` | `incidentId` 1..64; `note` non-empty 1..2000; `visibility?` enum `internal \| status_page` default `internal` | Appends a note; never overwrites. |
| `assign_incident` | `incidentId` 1..64; `assignee` valid operator email 1..254; `note?` <= 500 | Assigns an incident to an operator. |
| `update_incident_status` | `incidentId` 1..64; `status` enum `investigating \| identified \| monitoring \| resolved`; `note?` <= 2000 | Advances incident status with optional note. |
| `refresh_service_health` | `serviceId` 1..64 | Recomputes health summary; no config change. |
| `invalidate_cache` | `cacheKey` enum `all \| edge \| api \| assets \| studio`; `reason?` <= 500 | Purges one bounded cache scope. |
| `pause_schedule` | `scheduleId` 1..64; `reason` 1..500 | Pauses a schedule; reversible. |
| `resume_schedule` | `scheduleId` 1..64; `reason` 1..500 | Resumes a paused schedule. |
