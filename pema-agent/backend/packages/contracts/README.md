# pema-contracts

Shared, dependency-light contracts for the Pema CSKH agent. Imported by the BE (`apps/api`),
the AI worker (`apps/ai_worker`) and the OpenAPI generator. It must never import `app` or
`ai_worker`. Entity and endpoint mapping: `pema-agent/docs/CONTRACTS-AI01.md`.

Rules for changing it: additive only after stage A (new optional fields, new enum members);
renames and removals need a note in CONTRACTS-AI01.md and a coordinated change in every package.
