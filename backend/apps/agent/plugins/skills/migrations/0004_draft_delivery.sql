-- What an approved draft needs to go out the way the held reply would have: the outbound metadata
-- (thread_type group or user, quote...) and the external id of the message it answers.
ALTER TABLE sk_persona_draft ADD COLUMN IF NOT EXISTS metadata jsonb NOT NULL DEFAULT '{}'::jsonb;
ALTER TABLE sk_persona_draft ADD COLUMN IF NOT EXISTS reply_to text;

-- Drafts already waiting take both from the message they were written for.
UPDATE sk_persona_draft d
SET metadata = i.metadata, reply_to = i.external_id
FROM agent_ingress i
WHERE d.status = 'pending' AND i.id = d.ingress_id AND i.tenant_id = d.tenant_id AND i.agent = d.agent;
