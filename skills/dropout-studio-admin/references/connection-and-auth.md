# Connection, Authentication and Confirmation Protocol

Reference for `dropout-studio-admin`. Covers the Stateless Streamable HTTP JSON-RPC 2.0 transport, secret hygiene, operator identity, rate limits, body cap, error surfaces, metadata-only audit logging, Horcrux re-authentication and the full confirmation-token protocol.

## 1. Stateless Streamable HTTP Transport

- **Endpoint:** `POST https://dropoutstudio.co/api/admin/mcp`.
- **Protocol:** MCP Streamable HTTP carrying JSON-RPC 2.0 messages. Negotiated protocol version is `2025-03-26`; clients that send `2024-11-05` remain compatible and receive the server's `Mcp-Protocol-Version` header so they can see the active version.
- **Server identity:** `initialize` returns server info `{ "name": "dropout-studio-admin", "version": "1.0.0" }`.
- **Methods:** JSON-RPC methods are `initialize`, `ping`, `tools/list`, `tools/call`, `resources/list` and `resources/read`.
- **Stateless:** the server issues no `Mcp-Session-Id` and requires none; every request is self-contained with its Authorization and operator headers.
- **Notifications:** a JSON-RPC notification (a message without an `id`) returns `202 Accepted` with an empty body and is never answered with a JSON-RPC response object.
- **Method handling:** authentication runs first; after authentication, any non-POST method (`GET`, `DELETE`, `PUT`, `PATCH`, `OPTIONS`) returns `405` with `Allow: POST`. An unauthenticated non-POST request therefore still returns `401`.
- **Mandatory response headers:** every HTTP response, including errors and `202` notifications, carries `Cache-Control: private, no-store` and `Mcp-Protocol-Version: 2025-03-26`.
- **Content type:** requests must send `Content-Type: application/json`; other content types fail with `415`. Responses are `application/json` (no SSE stream is required for this stateless endpoint).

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
- **Body cap:** request bodies are limited to 256 KiB (`262144` bytes), enforced before JSON parsing. A larger body returns `413 Payload Too Large` and is not parsed or logged beyond metadata. An invalid `Content-Length` returns `400`.
- **Backoff:** clients honor `Retry-After` exactly, add small jitter, and never retry faster than the header allows.

## 5. Error Matrix

| Surface | HTTP | JSON-RPC / tool shape | Meaning and recovery |
| --- | --- | --- | --- |
| Invalid `Content-Length` or malformed JSON | `400` | JSON-RPC `-32700` Parse error or `-32600` Invalid Request | Fix the request; do not retry unchanged. |
| Missing or invalid Bearer token | `401` | `Unauthorized.` with `WWW-Authenticate: Bearer realm="dropout-studio-admin"` | Fix `ADMIN_MCP_TOKEN`; never guess or loop. |
| Non-allowlisted operator | `403` | `Operator is not authorized.` | Use an allowlisted `X-Admin-Operator` mailbox or omit it; never spoof another operator. |
| Non-POST method after auth | `405` | no body; `Allow: POST` header | Use POST only. |
| Oversized body over 262144 bytes | `413` | JSON-RPC error | Reduce the body, page results or narrow the request. |
| Wrong content type | `415` | JSON-RPC error | Send `Content-Type: application/json`. |
| Auth failure or operator rate limit exceeded | `429` | `Retry-After` header in seconds | Wait the full `Retry-After`, then retry once. |
| Internal failure | `500` | JSON-RPC `-32603` Internal error | Report the request ID; retry once after a short backoff. |
| Unconfigured `ADMIN_MCP_TOKEN` | `503` | `Admin MCP is not configured.` | Fail closed; the operator must configure `ADMIN_MCP_TOKEN` with `wrangler secret put ADMIN_MCP_TOKEN`. No retry. |
| Unknown JSON-RPC method | `200` | JSON-RPC `-32601` Method not found | Check the method name. |
| Unknown tool, unknown resource, invalid `params.arguments` type | `200` | JSON-RPC `-32602` Invalid params | Fix the tool or resource name and the arguments object type. |
| Resource read failed | `200` | JSON-RPC `-32603` Internal error | Report the request ID; retry once after a short backoff. |
| Tool failure: Zod schema validation error or runtime tool failure | `200` | MCP tool result `{ "isError": true, "content": [{ "type": "text", "text": "..." }] }` | Read the actionable text, fix the input or preconditions, and re-read live state before retrying. Never treat a tool result as success when `isError` is true. |
| Confirmation signing not configured | `200` | fresh preview with `confirmationAccepted: false` and `confirmationError: "not_configured"` | Fail closed; report that confirmation is unconfigured and ask the operator to set the signing secret. No retry. |
| Confirmation failure | `200` | fresh preview with `requiresConfirmation: true`, `confirmationAccepted: false`, `confirmationError: <reason>` | Recover per the reason table in section 7; never reuse the token. |

Every HTTP response carries `Cache-Control: private, no-store` and `Mcp-Protocol-Version`. Tool failures use the MCP `isError: true` result shape instead of pretending success.

## 6. Metadata-Only Audit Logging

- Each authenticated call records metadata-only JSON lines with these fields: `event: "admin_mcp_call"`, `requestId`, `operator`, `tool`, `phase`, `targetId`, `outcome`, `statusCode`, `durationMs`, `timestamp`.
- Never logged: request or response bodies, tool parameters, confirmation tokens, Authorization headers, cookie values, secret values, or personal data (emails, phone numbers, payout destinations).
- Audit records are append-only and rejected actions still emit an entry with the failure outcome.

## 7. Confirmation-Token Protocol

Applies to the 9 guarded tools across both families and the 13 guarded `horcrux_operations_action` actions. Guarded tools have **no `preview` parameter**. Unguarded read tools and the 10 unguarded operations actions do not accept a confirmation token.

### Preview and execute

1. **Preview:** call the guarded tool or action with all critical parameters and **omit `confirmationToken`**. Nothing mutates: the server runs `loadPreview` (read-only) and returns:

```json
{
  "requiresConfirmation": true,
  "tool": "<guarded tool or action>",
  "preview": {},
  "confirmationToken": "<base64url(payload)>.<base64url(hmac-sha256)>",
  "expiresAt": "<ISO-8601 timestamp>",
  "confirmationAccepted": false
}
```

2. **Token format:** `<base64url(payload)>.<base64url(hmac-sha256)>`, where the HMAC-SHA256 key uses the domain separator `${secret}:dropout-studio-admin-mcp-confirm-v1`. The payload binds the tool or action name, normalized operator, canonical digest, random nonce, issue time and expiry.
3. **Canonical digest:** SHA-256 over the UTF-8 canonical JSON of only the critical parameters: object keys sorted lexicographically at every depth, arrays preserved in order, no insignificant whitespace, compact separators `,` and `:`. The preview echoes the critical parameters so the caller can confirm them.
4. **TTL:** the token expires after `300_000` ms (5 minutes). The server writes the one-time nonce with a 360 s TTL (6 minutes) under KV key `mcp-confirm:<nonce>`, slightly longer than the token so an expired nonce cannot be replayed. This fails closed if the KV `RATE_LIMIT` binding is unavailable.
5. **Execute:** call the exact same tool or action within five minutes with identical critical parameters, the same `X-Admin-Operator`, and `confirmationToken`. On success the server executes once and returns `{ "executed": true, "tool": "<tool>", ... }`.
6. **Failure response:** any confirmation failure returns HTTP `200` with a fresh preview carrying `requiresConfirmation: true`, `confirmationAccepted: false` and `confirmationError: <reason>`; the operation does not execute.

### Failure reasons and recovery

| Reason | Trigger | Recovery |
| --- | --- | --- |
| `malformed` | Token is not the `<base64url(payload)>.<base64url(hmac-sha256)>` shape or lacks required claims. | Re-run preview (omit `confirmationToken`) and pass the returned token unchanged. |
| `signature` | HMAC-SHA256 verification fails because the token was tampered with or signed by another key. | Discard the token, re-run preview, never edit token contents. |
| `expired` | `expiresAt` has passed or the `300_000` ms TTL elapsed. | Re-read live state and run a fresh preview; never reuse an expired token. |
| `tool` | Token was issued for a different tool or for a different `horcrux_operations_action` action. | Preview the intended tool or action and execute with its own token. |
| `operator` | Token's operator differs from the current `X-Admin-Operator`. | Re-preview under the correct operator header; never spoof another operator. |
| `digest` | Any critical parameter changed between preview and execute. | Re-inspect the change and run a fresh preview with the corrected critical parameters. |
| `replay` | The one-time nonce under `mcp-confirm:<nonce>` was already consumed. The server rejects the request and skips `loadPreview`, so the preview loader never runs again; it echoes `criticalParams`. | Treat the operation as already executed; live re-read before deciding whether a new preview is needed. |
| `not_configured` | The confirmation signing secret is absent. | Fail closed: report that confirmation is unconfigured and ask the operator to configure the signing secret; never retry the same call. |

### Guarded surface summary

- **3 guarded Studio tools:** `studio_onboarding_delete`, `studio_referral_delete`, `studio_chat_delete`.
- **6 guarded Horcrux bridge tools:** `horcrux_store_move_to_starter`, `horcrux_billing_decide_claim`, `horcrux_feedback_merge`, `horcrux_operations_action`, `horcrux_releases_retire`, `horcrux_waitlist_delete`.
- **13 guarded `horcrux_operations_action` actions:** `revokeStarterReview`, `completeStarterReview`, `quarantineCustomStorefront`, `revokeCustomStorefront`, `recoverCustomStorefrontRevocation`, `recoverCustomStorefrontQuarantine`, `createCompliance`, `declareIncident`, `publishIncident`, `containIncident`, `recoverIncident`, `reopenIncident`, `decideCompliance`.
- **10 unguarded `horcrux_operations_action` actions:** `attestStarterReview`, `measureStarterSupport`, `measureStarterCost`, `attestStarterCourtesy`, `intakeCustomStorefrontVulnerability`, `transitionCustomStorefrontVulnerability`, `runCustomStorefrontRecoveryDrill`, `runStorefrontSandboxProof`, `runStorefrontSandboxAttestation`, `retryProvisioning`.

## 8. Horcrux Re-Authentication Bridge

- Horcrux bridge tools proxy the `/admin/horcrux/...` admin surface. When recent-auth has expired, any Horcrux bridge tool may return `{ "requiresReauth": true, "returnTo": "/admin/horcrux/..." }`.
- On `requiresReauth`: stop the workflow, tell the operator to re-authorize recent auth at the returned `returnTo` path, wait for the operator to confirm, then retry the call once. Never retry in a loop, never prompt for credentials, and never fall back to another auth path.
- The three read-only resources are safe to read at any time: `studio://admin/overview` (`application/json`, invokes `studio_overview_get`), `studio://admin/horcrux/shell` (`application/json`, invokes `horcrux_shell_get`; returns badges and recent-auth expiry, NOT markdown docs) and `studio://admin/connection-guide` (`text/markdown`, static connection and guardrail guide). The shell resource never bypasses re-authentication.
