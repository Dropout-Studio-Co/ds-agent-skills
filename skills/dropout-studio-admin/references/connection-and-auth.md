# Connection, Authentication and Confirmation Protocol

Reference for `dropout-studio-admin`. Covers the Streamable HTTP JSON-RPC transport, secret hygiene, operator identity, rate limits, body cap, error surfaces, metadata-only audit logging, Horcrux re-authentication and the full confirmation-token protocol.

## 1. Stateless Streamable HTTP Transport

- **Endpoint:** `POST https://dropoutstudio.co/api/admin/mcp`.
- **Protocol:** MCP Streamable HTTP carrying JSON-RPC 2.0 messages. Negotiated protocol version is `2025-03-26`; clients that send `2024-11-05` remain compatible and receive the server's `Mcp-Protocol-Version` header so they can see the active version.
- **Server identity:** `initialize` returns server info `{ "name": "dropout-studio-admin", "version": "1.0.0" }`.
- **Stateless:** the server issues no `Mcp-Session-Id` and requires none; every request is self-contained with its Authorization and operator headers.
- **Notifications:** a JSON-RPC notification (a message without an `id`) returns `202 Accepted` with an empty body and is never answered with a JSON-RPC response object.
- **Method handling:** after authentication, any non-POST method (`GET`, `DELETE`, `PUT`, `PATCH`, `OPTIONS`) returns `405` with `Allow: POST`. Authentication is checked before method handling so an unauthenticated non-POST request still returns `401`.
- **Mandatory response headers:** every HTTP response, including errors and `202` notifications, carries `Cache-Control: private, no-store` and `Mcp-Protocol-Version`.
- **Content type:** requests use `application/json`; other content types fail with `415`. Responses are `application/json` (no SSE stream is required for this stateless endpoint).

## 2. Secret Hygiene and Bearer Authentication

- **Token:** `ADMIN_MCP_TOKEN`, at least 32 characters, is set only on the server with `wrangler secret put ADMIN_MCP_TOKEN`. Never commit it, paste it into prompts or reports, echo it in shell history, or write it into skill or repository files.
- **Header:** every request sends `Authorization: Bearer $ADMIN_MCP_TOKEN`.
- **Constant-time check:** the server computes SHA-256 of the expected token and SHA-256 of the presented token, then compares the digests with a constant-time XOR loop over all bytes. Token length never leaks through timing, and missing, malformed or wrong tokens all return the same `401 Unauthorized` without detail.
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

`X-Admin-Operator` may be omitted; when present it must be the operator's email address. The placeholder is resolved by the operator's environment, not stored in this skill.

## 3. Operator Identity

- **Header:** `X-Admin-Operator` is optional and defaults to `support@dropoutstudio.co`.
- **Normalization:** the server trims surrounding whitespace and lowercases the value before validation, audit logging and token binding.
- **Validation:** a present value must be a syntactically valid email address of at most 254 characters; otherwise the request fails with `400 Bad Request` and error code `invalid_operator`.
- **Binding:** the normalized operator is recorded in metadata-only audit logs and signed into every confirmation token, so a token previewed by one operator cannot be confirmed under another.

## 4. Rate Limits and Body Cap

- **Authentication failures:** 20 failed authentication attempts per 15 minutes per client IP, keyed on `cf-connecting-ip`. The counter is checked before the Bearer comparison, so brute-force attempts never reach token verification. Requests over the limit receive `429` with `Retry-After`.
- **Authenticated calls:** 120 calls per 60 seconds per normalized operator (X-Admin-Operator). Over the limit returns `429 Too Many Requests` with a `Retry-After` header in seconds.
- **Body cap:** request bodies are limited to 256 KiB (`262144` bytes), enforced before JSON parsing. A larger body returns `413 Payload Too Large` and is not parsed or logged beyond metadata.
- **Backoff:** clients honor `Retry-After` exactly, add small jitter, and never retry faster than the header allows.

## 5. Error Matrix

| Surface | HTTP | JSON-RPC / tool shape | Meaning and recovery |
| --- | --- | --- | --- |
| Malformed JSON or invalid JSON-RPC envelope | `400` | JSON-RPC `-32700` parse error or `-32600` invalid request | Fix the request; do not retry unchanged. |
| Invalid operator header | `400` | JSON-RPC `-32600` with `data.code: "invalid_operator"` | Send a valid `X-Admin-Operator` email or omit it. |
| Missing or invalid Bearer token | `401` | JSON-RPC `-32600` with `data.code: "unauthorized"` | Fix `ADMIN_MCP_TOKEN`; never guess or loop. |
| Confirmation operator mismatch | `403` | JSON-RPC error with `data.reason: "operator"` | Re-preview under the current operator header; never spoof another operator. |
| Non-POST method after auth | `405` | no body; `Allow: POST` header | Use POST only. |
| Oversized body over 262144 bytes | `413` | JSON-RPC error with `data.code: "payload_too_large"` | Reduce the body, page results or narrow the request. |
| Wrong content type | `415` | JSON-RPC error with `data.code: "unsupported_media_type"` | Send `Content-Type: application/json`. |
| Rate limit exceeded | `429` | JSON-RPC error with `data.code: "rate_limited"`; `Retry-After` header | Wait for `Retry-After`, then retry once. |
| Unknown JSON-RPC method | `200` | JSON-RPC `-32601` method not found | Check the tool or method name. |
| Invalid params or schema violation | `200` | JSON-RPC `-32602` invalid params | Fix fields, bounds or enums from the tool schema. |
| Internal failure | `500` | JSON-RPC `-32603` internal error | Report the request ID; retry once after a short backoff. |
| Confirmation signing not configured | `503` | JSON-RPC error with `data.reason: "not_configured"` | Fail closed; operator must configure the signing secret. No retry. |
| Tool execution failure | `200` | MCP tool result with `isError: true` and `structuredContent.error` | Read `error.code` (`invalid_input`, `not_found`, `conflict`, `revision_conflict`, `confirmation_required`, `confirmation_failed`, `forbidden_operator`, `requires_reauth`, `unconfigured`, `dependency_failed`, `rate_limited`, `payload_too_large`, `not_allowed`) and take the matching recovery step. |

Every tool result returns MCP `content` plus structured content; errors use `isError: true` instead of pretending success. Horcrux bridge failures return either that tool error with `code: "requires_reauth"` or a payload carrying `requiresReauth: true`; both mean the Horcrux upstream session must be re-authorized by the operator before another call.

## 6. Metadata-Only Audit Logging

- Each authenticated call records metadata only: timestamp, request ID, tool or action name, normalized operator, outcome, duration in milliseconds and error code.
- Never logged: request or response bodies, tool parameters, confirmation tokens, Authorization headers, cookie values, secret values, or personal data (emails, phone numbers, payout destinations).
- Audit records are append-only and reject actions still emit an entry with the failure outcome.

## 7. Confirmation-Token Protocol

Applies to all 9 guarded Studio tools and the 13 guarded `horcrux_operations_action` actions. Unguarded read tools and the 10 unguarded operations actions do not accept a confirmation token.

### Preview and execute

1. **Preview:** call the guarded tool or action with `preview: true` and all critical parameters. Nothing mutates and no dependency loader for the write runs. The response contains the canonical digest, `expiresAt`, and `confirmationToken`.
2. **Token:** `confirmationToken` starts with `dropout-studio-admin-mcp-confirm-v1` and encodes the tool or action name, normalized operator, canonical digest, random nonce, issue time and expiry, authenticated with HMAC-SHA256 using the server's confirmation signing secret.
3. **Canonical digest:** SHA-256 over the UTF-8 canonical JSON of only the critical parameters: object keys sorted lexicographically at every depth, arrays preserved in order, no insignificant whitespace, compact separators `,` and `:`. Responses show the digest so the caller can confirm the previewed critical parameters.
4. **TTL:** the token expires after `300_000` ms (5 minutes). The server writes the one-time nonce to KV under key `mcp-confirm:<nonce>` with a 360 s TTL (6 minutes), slightly longer than the token so an expired nonce cannot be replayed.
5. **Confirm:** call the same tool or action with `preview` omitted or `false`, the identical critical parameters, and `confirmationToken`. The server validates the token, atomically consumes the nonce, and executes the operation once.

### Failure reasons and recovery

| Reason | Trigger | Recovery |
| --- | --- | --- |
| `malformed` | Token is missing its `dropout-studio-admin-mcp-confirm-v1` prefix, is not valid encoded token data, or lacks required claims. | Re-run preview and pass the returned `confirmationToken` unchanged. |
| `signature` | HMAC-SHA256 verification fails because the token was tampered with or signed by another key. | Discard the token, re-run preview, never edit token contents. |
| `expired` | `expiresAt` has passed or the 300_000 ms TTL elapsed. | Re-read the record and run a fresh preview; never reuse an expired token. |
| `tool` | Token was issued for a different tool or for a different `horcrux_operations_action` action. | Preview the intended tool or action and confirm with its own token. |
| `operator` | Token's operator differs from the current normalized `X-Admin-Operator` (HTTP `403`). | Re-preview under the correct operator header; never spoof the operator. |
| `digest` | Any critical parameter changed between preview and confirm. | Re-inspect the change and run a fresh preview with the new critical parameters. |
| `replay` | The one-time nonce in `mcp-confirm:<nonce>` was already consumed. The server rejects the request and skips `loadPreview`, so the preview loader never runs again. | Treat the operation as already executed; re-read live state before deciding whether a new preview is needed. |
| `not_configured` | The server's confirmation signing secret is absent (HTTP `503`). | Fail closed: report that confirmation is unconfigured and ask the operator to set the signing secret; never retry the same call. |

### Guarded surface summary

- **9 guarded Studio tools:** `studio_approve_bangla_qr_claim`, `studio_reject_bangla_qr_claim`, `studio_update_onboarding`, `studio_update_referral`, `studio_reply_chat`, `studio_delete_asset`, `studio_export_payouts_csv`, `studio_publish_feedback`, `studio_manage_release`.
- **13 guarded `horcrux_operations_action` actions:** `restart_service`, `scale_service`, `rollback_deployment`, `deploy_release`, `promote_release`, `set_feature_flag`, `update_config`, `rotate_secret`, `run_job`, `cancel_job`, `resume_job`, `move_store_to_starter`, `resolve_compliance_case`.
- **10 unguarded `horcrux_operations_action` actions:** `acknowledge_alert`, `resolve_alert`, `snooze_alert`, `add_incident_note`, `assign_incident`, `update_incident_status`, `refresh_service_health`, `invalidate_cache`, `pause_schedule`, `resume_schedule`.

## 8. Horcrux Re-Authentication Bridge

- Horcrux bridge tools proxy an upstream admin session. When that upstream session expires or loses authorization, the bridge returns `requiresReauth: true` on the bridge status payload, or an MCP tool error with `code: "requires_reauth"`.
- On `requiresReauth`: stop the workflow, tell the operator which Horcrux session needs re-authorization, wait for the operator to confirm, then retry the read once. Never retry in a loop, never prompt for credentials, and never fall back to another auth path.
- The three read-only resources (`studio://admin/overview`, `studio://admin/horcrux/shell`, `studio://admin/connection-guide`) are safe to read at any time; the shell resource is documentation only and never bypasses re-authentication.
