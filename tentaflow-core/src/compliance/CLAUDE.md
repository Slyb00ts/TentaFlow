# Compliance Core

## Compliance Core

`tentaflow-core/src/compliance/` - shared core layer for GDPR/RODO, AI audit, retention, ROPA,
DSAR, consents, DPIA, breach register. Migration `compliance_core_foundation` creates the
canonical tables and seeds per-org defaults; UI-visible text uses `*_translations` fields
validated by `json_valid` (seed must include at least `pl` + `en`). `compliance_ai_events` holds
one AI call/session and links to the `audit_log` chain via `audit_log_id` (prompts, responses,
sources, tool calls have dedicated compliance AI tables, where the gateway stores `[protected]`
instead of the text of a prompt, an answer or a tool error). `AiGateway` is the central entry
for blocking + streaming chat and addon `llm_generate`. AI-audit retention resolves via
`compliance_retention_policies` and cannot be shorter than 183 days. Admin protocol:
`MessageBody::ComplianceAdminBody` + `tentaflow-protocol/src/compliance.rs` (CBOR carries
summaries, never prompt/response bodies). Access needs `compliance.read`; `org_admin` and `dpo`
also get `compliance.write`. The data catalogue, the registers and the AI tasks (`governance/`,
`GovernanceRequest`) go by rights of their own (`REGISTER_PERMISSIONS`), read again for every operation.
