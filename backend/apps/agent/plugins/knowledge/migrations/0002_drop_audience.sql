-- Remove audience splitting (patient/staff): one shared knowledge store serves all channels.
-- Runs in schema agent_rt (agent db migrate-plugins).

ALTER TABLE agent_rt.kb_source DROP COLUMN IF EXISTS audience;
