CREATE TABLE clinic.agent_event (
    id bigint GENERATED ALWAYS AS IDENTITY NOT NULL,
    clinic_id uuid NOT NULL,
    event_id uuid DEFAULT gen_random_uuid() NOT NULL,
    kind text NOT NULL,
    payload jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    attempts integer DEFAULT 0 NOT NULL,
    next_attempt_at timestamp with time zone DEFAULT now() NOT NULL,
    delivered_at timestamp with time zone,
    failed_at timestamp with time zone,
    last_error text,
    CONSTRAINT agent_event_pkey PRIMARY KEY (id),
    CONSTRAINT agent_event_event_id_key UNIQUE (event_id),
    CONSTRAINT agent_event_kind_check CHECK (kind IN ('appointment.changed', 'person.changed')),
    CONSTRAINT agent_event_clinic_id_fkey FOREIGN KEY (clinic_id) REFERENCES clinic.clinic(id)
);

CREATE INDEX agent_event_due_idx ON clinic.agent_event USING btree (next_attempt_at, id)
    WHERE delivered_at IS NULL AND failed_at IS NULL;

GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE clinic.agent_event TO be_app;
