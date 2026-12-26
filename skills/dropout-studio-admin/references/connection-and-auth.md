# Connection, Authentication and Confirmation Protocol

Reference for `dropout-studio-admin`. Covers the Stateless Streamable HTTP JSON-RPC 2.0 transport, secret hygiene, operator identity, rate limits, body cap, error surfaces, metadata-only audit logging, Horcrux re-authentication and the full confirmation-token protocol.

## 1. Stateless Streamable HTTP Transport

- **Endpoint:** `POST https://dropoutstudio.co/api/admin/mcp`.
- **Protocol:** MCP Streamable HTTP carrying JSON-RPC 2.0 messages. Negotiated protocol version is `2025-03-26`; clients that send `2024-11-05` remain compatible and receive the server's `Mcp-Protocol-Version` header so they can see the active version.
- **Server identity:** `initialize` returns server info `{ "name": "dropout-studio-admin", "version": "1.0.0" }`.
- **Methods:** JSON-RPC methods are `initialize`, `ping`, `tools/list`, `tools/call`, `resources/list` and `resources/read`.
- **Stateless:** the server issues no `Mcp-Session-Id` and requires none; every request is self-contained with its Authorization and operator headers.
- **Notifications:** a JSON-RPC notification (a message without an `id`) returns `202 Accepted` with an empty body and is never answered with a JSON-RPC response object.
- **Method handling:** authentication runs first; after authentication, the exported non-POST methods (`GET`, `DELETE`, `PUT`, `PATCH`) return `405` with `Allow: POST` and JSON body `{ "error": "Method not allowed. Use POST." }`. An unauthenticated non-POST request therefore still returns `401`.
- **Mandatory response headers:** every HTTP response, including errors and `202` notifications, carries `Cache-Control: private, no-store` and `Mcp-Protocol-Version: 2025-03-26`.
- **Content type:** requests must send `Content-Type: application/json`; other content types fail with `415` and plain JSON body `{ "error": "Content-Type must be application/json." }`. Responses are `application/json` (no SSE stream is required for this stateless endpoint).

## 2. Secret Hygiene and Bearer Authentication

- **Token:** `ADMIN_MCP_TOKEN`, at least 32 characters, is set only on the server with `wrangler secret put ADMIN_MCP_TOKEN`. Never place it in `wrangler.jsonc`, `.env` or git, never paste it into prompts or reports, never echo it in shell history, and never write it into skill or repository files.
- **Unconfigured server:** when `ADMIN_MCP_TOKEN` is unset or shorter than 32 characters, the endpoint fails closed with HTTP `503` and the message `Admin MCP is not configured.`.
- **Header:** every request sends `Authorization: Bearer $ADMIN_MCP_TOKEN`. Missing or invalid tokens return HTTP `401` with body `Unauthorized.` and header `WWW-Authenticate: Bearer realm="dropout-studio-admin"`.
- **Constant-time check:** the server computes SHA-256 of the expected token and SHA-256 of the presented token, then compares the digests with a constant-time XOR loop over all bytes. Token length never leaks through timing, and missing, malformed or wrong tokens all return the same `401 Unauthorized.` without detail.
- **Never use `E2E_BYPASS_AUTH`:** that flag exists only for disposable end-to-end test environments. The admin MCP endpoint must never accept or enable `E2E_BYPASS_AUTH`, and operators must never set it in any shared or production environment.
- **Client configuration (harness-agnostic):** use an HTTP MCP entry that reads the token from the environment placeholder `${ADMIN_MCP_TOKEN}` and never embeds a literal secret:

```json
{
  "mcpServers": {
    "dropout-studio-admin": {
      "type": "http",
      "url": "https://dropoutstudio.co/api/admin/mcp",
      "headers": {
        "Authorization": "Bearer ${ADMIN_MCP_TOKEN}",
        "X-Admin-Operator": "${ADMIN_OPERATOR_EMAIL}"
      }
    }
  }
}
```

`X-Admin-Operator` may be omitted. The placeholders are resolved by the operator's environment, not stored in this skill.

## 3. Operator Identity

- **Header:** `X-Admin-Operator` is optional and is an allowlisted operator mailbox; when omitted the server defaults to `support@dropoutstudio.co`.
- **Validation:** a non-allowlisted operator returns HTTP `403` with body `Operator is not authorized.`. There is no `400 invalid_operator` response.
- **Binding:** the normalized operator is recorded in metadata-only audit logs and signed into every confirmation token, so a token previewed by one operator cannot be confirmed under another. A confirmation operator mismatch returns the confirmation failure reason `operator`.

## 4. Rate Limits and Body Cap

- **Authentication failures:** 20 auth failures per 15 minutes per client IP, keyed on the trusted route client address or `cf-connecting-ip`; `x-forwarded-for` is ignored. The lockout is checked before the Bearer comparison, so brute-force attempts never reach token verification. Requests over the limit receive `429` with `Retry-After`.
- **Authenticated calls:** 120 auth calls per 60 seconds per normalized operator (`X-Admin-Operator`). Over the limit returns `429 Too Many Requests` with a `Retry-After` header in seconds.
- **KV backing:** counters live in the KV namespace `RATE_LIMIT`; a confirmation nonce is also stored there under `mcp-confirm:<nonce>` with a 360 s TTL, and confirmation fails closed if `RATE_LIMIT` is unbound.
- **Body cap:** request bodies are limited to 256 KiB (`262144` bytes), enforced before JSON parsing. A larger body returns `413 Payload Too Large` with plain JSON body `{ "error": "Request body is too large." }` and is not parsed or logged beyond metadata. An invalid `Content-Length` returns `400` with plain JSON body `{ "error": "Invalid Content-Length header." }`.
- **Backoff:** clients honor `Retry-After` exactly, add small jitter, and never retry faster than the header allows.

## 5. Error Matrix

| Surface | HTTP | JSON-RPC / tool shape | Meaning and recovery |
| --- | --- | --- | --- |
| Invalid `Content-Length` | `400` | plain JSON `{ "error": "Invalid Content-Length header." }` | Fix the header; do not retry unchanged. |
| Malformed JSON body | `400` | JSON-RPC `-32700` Parse error envelope | Fix the JSON body; do not retry unchanged. |
| Invalid JSON-RPC envelope | `400` | JSON-RPC `-32600` Invalid Request envelope | Send a valid JSON-RPC 2.0 request object. |
| Missing or invalid Bearer token | `401` | `Unauthorized.` with `WWW-Authenticate: Bearer realm="dropout-studio-admin"` | Fix `ADMIN_MCP_TOKEN`; never guess or loop. |
| Non-allowlisted operator | `403` | `Operator is not authorized.` | Use an allowlisted `X-Admin-Operator` mailbox or omit it; never spoof another operator. |
| Non-POST method after auth | `405` | JSON body `{ "error": "Method not allowed. Use POST." }` plus `Allow: POST` header | Use POST only. |
| Oversized body over 262144 bytes | `413` | plain JSON `{ "error": "Request body is too large." }` | Reduce the body, page results or narrow the request. |
| Wrong content type | `415` | plain JSON `{ "error": "Content-Type must be application/json." }` | Send `Content-Type: application/json`. |
| Auth failure or operator rate limit exceeded | `429` | `Retry-After` header in seconds | Wait the full `Retry-After`, then retry once. |
| Unconfigured `ADMIN_MCP_TOKEN` | `503` | `Admin MCP is not configured.` | Fail closed; the operator must configure `ADMIN_MCP_TOKEN` with `wrangler secret put ADMIN_MCP_TOKEN`. No retry. |
| Unknown JSON-RPC method | `200` | JSON-RPC `-32601` Method not found | Check the method name. |
| Unknown tool, unknown resource, invalid `params.arguments` type | `200` | JSON-RPC `-32602` Invalid params | Fix the tool or resource name and the arguments object type. |
| Resource read failed | `200` | JSON-RPC `-32603` Internal error | Report the request ID; retry once after a short backoff. |
| Tool failure: Zod schema validation error or runtime tool failure | `200` | MCP tool result `{ "isError": true, "content": [{ "type": "text", "text": "..." }] }` | Read the actionable text, fix the input or preconditions, and re-read live state before retrying. Never treat a tool result as success when `isError` is true. |
| Unconfigured guarded call (short `ADMIN_MCP_TOKEN` or unbound `RATE_LIMIT` KV) | `200` | MCP tool result `{ "isError": true, "content": [{ "type": "text", "text": "Admin MCP is not configured." }] }` or text `Confirmation replay protection is not configured.` | Fail closed: report the exact tool error and ask the operator to configure `ADMIN_MCP_TOKEN` with `wrangler secret put ADMIN_MCP_TOKEN` and bind `RATE_LIMIT`; never a successful mutation. |
| Confirmation failure | `200` | fresh preview with `requiresConfirmation: true`, `confirmationAccepted: false`, `confirmationError: <reason>` | Recover per the reason table in section 7; never reuse the token. |

Every HTTP response carries `Cache-Control: private, no-store` and `Mcp-Protocol-Version`. Tool failures use the MCP `isError: true` result shape instead of pretending success.

## 6. Metadata-Only Audit Logging

- Each authenticated call records metadata-only JSON lines with these fields: `event: "admin_mcp_call"`, `requestId`, `operator`, `tool`, `phase`, `targetId`, `outcome`, `statusCode`, `durationMs`, `timestamp`.
- The operator's email IS logged in the `operator` field.
- Never logged: customer/applicant/claimant PII (customer emails, phone numbers, payout details, raw chat content), request or response bodies, tool parameters, confirmation tokens, Authorization headers, cookie values, or secret values.
- Audit records are append-only and rejected actions still emit an entry with the failure outcome.

## 7. Confirmation-Token Protocol

Applies to the 9 guarded tools across both families and the 13 guarded `horcrux_operations_action` actions. Guarded tools have **no `preview` parameter**. Unguarded read tools and the 10 unguarded operations actions do not accept a confirmation token.

### Preview and execute

1. **Preview:** call the guarded tool or action with all critical parameters and **omit `confirmationToken`**. Nothing mutates: the server runs `loadPreview` (read-only) and returns:

```json
{
  "requiresConfirmation": true,
  "tool": "<guarded tool>",
  "preview": {},
  "confirmationToken": "<base64url(payload)>.<base64url(hmac-sha256)>",
  "expiresAt": 1735689600000,
  "confirmationAccepted": false
}
```

`expiresAt` is a Unix epoch milliseconds integer (the payload `exp` claim), never a date string.

2. **Token format:** `<base64url(payload)>.<base64url(hmac-sha256)>`, where the HMAC-SHA256 key is derived directly from `ADMIN_MCP_TOKEN` using the domain separator `${ADMIN_MCP_TOKEN}:dropout-studio-admin-mcp-confirm-v1}`. There is no separate confirmation key. The payload claims are exactly `{ "v": 1, "tool": "<guarded tool>", "operator": "<normalized operator>", "digest": "<sha-256 hex>", "exp": <Unix epoch milliseconds>, "nonce": "<random>" }`. For `horcrux_operations_action`, `payload.tool` is always the constant `"horcrux_operations_action"` and the chosen `action` is hashed inside the critical parameters.
3. **Canonical digest:** SHA-256 over the UTF-8 canonical JSON of only the critical parameters: object keys sorted lexicographically at every depth, arrays preserved in order, no insignificant whitespace, compact separators `,` and `:`. The preview echoes the critical parameters so the caller can confirm them.
4. **TTL:** the token expires after `300_000` ms (5 minutes). The server writes the one-time nonce with a 360 s TTL (6 minutes) under KV key `mcp-confirm:<nonce>`, slightly longer than the token so an expired nonce cannot be replayed. This fails closed if the KV `RATE_LIMIT` binding is unavailable.
5. **Execute:** call the exact same tool or action within five minutes with identical critical parameters, the same `X-Admin-Operator`, and `confirmationToken`. On success the server executes once and returns `{ "executed": true, "tool": "<tool>", ... }`.
6. **Failure response:** any confirmation failure returns HTTP `200` with a fresh preview carrying `requiresConfirmation: true`, `confirmationAccepted: false` and `confirmationError: <reason>`; the operation does not execute.

### loadPreview live-reload split

- **5 guarded tools load live state in `loadPreview`:** `studio_onboarding_delete` (loads submission, asset keys and proposal key), `studio_referral_delete` (loads the referral row), `studio_chat_delete` (loads conversation title and `messageCount`), `horcrux_billing_decide_claim` (loads the live claim and `banglaQr.destination` at both preview and execute) and `horcrux_waitlist_delete` (loads the waitlist row and verifies non-accepted).
- **4 guarded tools echo caller-supplied `criticalParams` in `loadPreview` without calling Horcrux:** `horcrux_store_move_to_starter`, `horcrux_feedback_merge`, `horcrux_operations_action` and `horcrux_releases_retire`. Read live state beforehand (`horcrux_store_get`, `horcrux_feedback_list`, `horcrux_operations_get`, `horcrux_releases_list`) to obtain current revisions/transition analysis and detect drift.

### Failure reasons and recovery

| Reason | Trigger | Recovery |
| --- | --- | --- |
| `malformed` | Token is not the `<base64url(payload)>.<base64url(hmac-sha256)>` shape or lacks required claims. | Re-run preview (omit `confirmationToken`) and pass the returned token unchanged. |
| `signature` | HMAC-SHA256 verification fails because the token was tampered with or signed with a different `ADMIN_MCP_TOKEN`. | Discard the token, re-run preview, never edit token contents. |
| `expired` | `expiresAt` has passed or the `300_000` ms TTL elapsed. | Re-read live state and run a fresh preview; never reuse an expired token. |
| `tool` | Token was issued for a different MCP tool name. | Preview the intended MCP tool and execute with its own token. |
| `operator` | Token's operator differs from the current `X-Admin-Operator`. | Re-preview under the correct operator header; never spoof another operator. |
| `digest` | Any critical parameter changed between preview and execute, including reusing a token for a different `horcrux_operations_action` action (`payload.tool` stays constant, so the action is inside the digest). | Re-inspect the change and run a fresh preview with the corrected critical parameters. |
| `replay` | The one-time nonce under `mcp-confirm:<nonce>` was already consumed. The server rejects the request and skips `loadPreview`, so the preview loader never runs again; it echoes `criticalParams`. | Treat the operation as already executed; live re-read before deciding whether a new preview is needed. |
| `not_configured` | Internal `verifyConfirmationToken` failure value when `ADMIN_MCP_TOKEN` is shorter than 32 characters or `RATE_LIMIT` KV is unbound. At the HTTP/MCP tool surface this fails closed as an `isError: true` tool result (`Admin MCP is not configured.` or `Confirmation replay protection is not configured.`), and HTTP `503` at auth for a missing or short `ADMIN_MCP_TOKEN`; it is never returned as a fresh preview. | Fail closed: report the exact error and ask the operator to configure `ADMIN_MCP_TOKEN` with `wrangler secret put ADMIN_MCP_TOKEN` and bind `RATE_LIMIT`; never retry the same call. |

For `horcrux_operations_action`, `payload.tool` is the constant `"horcrux_operations_action"` and `action` is inside `criticalParams`, so a token reused for a different `horcrux_operations_action` action fails with `digest`; `tool` fires only across two different MCP tool names.

### Guarded surface summary

- **3 guarded Studio tools:** `studio_onboarding_delete`, `studio_referral_delete`, `studio_chat_delete`.
- **6 guarded Horcrux bridge tools:** `horcrux_store_move_to_starter`, `horcrux_billing_decide_claim`, `horcrux_feedback_merge`, `horcrux_operations_action`, `horcrux_releases_retire`, `horcrux_waitlist_delete`.
- **13 guarded `horcrux_operations_action` actions:** `revokeStarterReview`, `completeStarterReview`, `quarantineCustomStorefront`, `revokeCustomStorefront`, `recoverCustomStorefrontRevocation`, `recoverCustomStorefrontQuarantine`, `createCompliance`, `declareIncident`, `publishIncident`, `containIncident`, `recoverIncident`, `reopenIncident`, `decideCompliance`.
- **10 unguarded `horcrux_operations_action` actions:** `attestStarterReview`, `measureStarterSupport`, `measureStarterCost`, `attestStarterCourtesy`, `intakeCustomStorefrontVulnerability`, `transitionCustomStorefrontVulnerability`, `runCustomStorefrontRecoveryDrill`, `runStorefrontSandboxProof`, `runStorefrontSandboxAttestation`, `retryProvisioning`.

## 8. Horcrux Re-Authentication Bridge

- Horcrux bridge tools proxy the `/admin/horcrux/...` admin surface. When recent-auth has expired, any Horcrux bridge tool may return `{ "requiresReauth": true, "returnTo": "/admin/horcrux/..." }`.
- On `requiresReauth`: stop the workflow, tell the operator to re-authorize recent auth at the returned `returnTo` path, wait for the operator to confirm, then retry the call once. Never retry in a loop, never prompt for credentials, and never fall back to another auth path.
- The three read-only resources are safe to read at any time: `studio://admin/overview` (`application/json`, invokes `studio_overview_get`), `studio://admin/horcrux/shell` (`application/json`, invokes `horcrux_shell_get`; returns badges and recent-auth expiry, NOT markdown docs) and `studio://admin/connection-guide` (`text/markdown`, static connection and guardrail guide). The shell resource never bypasses re-authentication.
