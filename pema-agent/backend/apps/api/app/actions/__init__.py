"""Use-case layer shared by REST routes, scheduler and the AI worker's HTTP tools: authorisation,
clinic filter, audit, idempotency. Must not import adapters, api or AI (enforced). Owned by B1/B2.
Sending goes through the ``ChannelPort`` protocol injected by ``app.bootstrap``."""
