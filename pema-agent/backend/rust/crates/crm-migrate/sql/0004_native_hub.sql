-- 0004_native_hub: GHTK, MISA, National Prescription Portal and chat channel links, kept by the CRM itself.
-- Every `*_cipher` column holds a sealed value (AES-256-GCM), never plain text. Only be_app may use these tables.

CREATE TABLE IF NOT EXISTS clinic.hub_ghtk_config (
    clinic_id uuid NOT NULL,
    environment text DEFAULT 'staging' NOT NULL,
    shop_code text DEFAULT '' NOT NULL,
    token_cipher text,
    token_masked text,
    webhook_secret text,
    pick_name text DEFAULT '' NOT NULL,
    pick_tel text DEFAULT '' NOT NULL,
    pick_address text DEFAULT '' NOT NULL,
    pick_province text DEFAULT '' NOT NULL,
    pick_district text DEFAULT '' NOT NULL,
    pick_ward text DEFAULT '' NOT NULL,
    verified_at timestamp with time zone,
    updated_at timestamp with time zone DEFAULT now(),
    CONSTRAINT hub_ghtk_config_pkey PRIMARY KEY (clinic_id),
    CONSTRAINT hub_ghtk_config_clinic_id_fkey FOREIGN KEY (clinic_id) REFERENCES clinic.clinic(id)
);

GRANT SELECT,INSERT,UPDATE,DELETE ON TABLE clinic.hub_ghtk_config TO be_app;

CREATE TABLE IF NOT EXISTS clinic.hub_ghtk_shipment (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    clinic_id uuid NOT NULL,
    partner_id text NOT NULL,
    tracking_code text,
    state text DEFAULT 'sending' NOT NULL,
    status_code integer,
    status_text text DEFAULT '' NOT NULL,
    order_id uuid,
    patient_id uuid,
    recipient_name text DEFAULT '' NOT NULL,
    recipient_tel text DEFAULT '' NOT NULL,
    recipient_address text DEFAULT '' NOT NULL,
    province text DEFAULT '' NOT NULL,
    -- NULL for a two-level address (province and ward only).
    district text,
    ward text DEFAULT '' NOT NULL,
    weight_grams integer DEFAULT 0 NOT NULL,
    cod_vnd bigint DEFAULT 0 NOT NULL,
    value_vnd bigint DEFAULT 0 NOT NULL,
    fee_vnd bigint,
    insurance_fee_vnd bigint,
    transport text DEFAULT 'road' NOT NULL,
    shop_pays_fee boolean DEFAULT true NOT NULL,
    pick_option text DEFAULT 'cod' NOT NULL,
    pick_date text,
    pick_shift integer,
    products_json jsonb DEFAULT '[]'::jsonb NOT NULL,
    note text DEFAULT '' NOT NULL,
    cancellable boolean DEFAULT false NOT NULL,
    error text,
    estimated_pick_at timestamp with time zone,
    estimated_deliver_at timestamp with time zone,
    history_json jsonb DEFAULT '[]'::jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    synced_at timestamp with time zone,
    CONSTRAINT hub_ghtk_shipment_pkey PRIMARY KEY (id),
    CONSTRAINT hub_ghtk_shipment_partner_id_key UNIQUE (partner_id),
    CONSTRAINT hub_ghtk_shipment_clinic_id_fkey FOREIGN KEY (clinic_id) REFERENCES clinic.clinic(id)
);

CREATE INDEX IF NOT EXISTS hub_ghtk_shipment_created_idx
    ON clinic.hub_ghtk_shipment USING btree (clinic_id, created_at DESC);
CREATE INDEX IF NOT EXISTS hub_ghtk_shipment_tracking_idx
    ON clinic.hub_ghtk_shipment USING btree (clinic_id, tracking_code) WHERE tracking_code IS NOT NULL;
CREATE INDEX IF NOT EXISTS hub_ghtk_shipment_order_idx
    ON clinic.hub_ghtk_shipment USING btree (clinic_id, order_id) WHERE order_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS hub_ghtk_shipment_patient_idx
    ON clinic.hub_ghtk_shipment USING btree (clinic_id, patient_id) WHERE patient_id IS NOT NULL;

GRANT SELECT,INSERT,UPDATE,DELETE ON TABLE clinic.hub_ghtk_shipment TO be_app;

CREATE TABLE IF NOT EXISTS clinic.hub_ghtk_webhook_event (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    clinic_id uuid NOT NULL,
    dedup_key text NOT NULL,
    received_at timestamp with time zone DEFAULT now() NOT NULL,
    event_at timestamp with time zone,
    tracking_code text DEFAULT '' NOT NULL,
    partner_id text,
    status_code integer DEFAULT 0 NOT NULL,
    status_text text DEFAULT '' NOT NULL,
    reason_code text,
    reason text,
    fee_vnd bigint,
    cod_vnd bigint,
    weight_grams integer,
    outcome text DEFAULT 'accepted' NOT NULL,
    duplicates integer DEFAULT 0 NOT NULL,
    error text,
    raw_json jsonb DEFAULT '{}'::jsonb NOT NULL,
    CONSTRAINT hub_ghtk_webhook_event_pkey PRIMARY KEY (id),
    CONSTRAINT hub_ghtk_webhook_event_dedup_key_key UNIQUE (dedup_key),
    CONSTRAINT hub_ghtk_webhook_event_clinic_id_fkey FOREIGN KEY (clinic_id) REFERENCES clinic.clinic(id)
);

CREATE INDEX IF NOT EXISTS hub_ghtk_webhook_event_received_idx
    ON clinic.hub_ghtk_webhook_event USING btree (clinic_id, received_at DESC);
CREATE INDEX IF NOT EXISTS hub_ghtk_webhook_event_tracking_idx
    ON clinic.hub_ghtk_webhook_event USING btree (clinic_id, tracking_code);
CREATE INDEX IF NOT EXISTS hub_ghtk_webhook_event_partner_idx
    ON clinic.hub_ghtk_webhook_event USING btree (clinic_id, partner_id) WHERE partner_id IS NOT NULL;

GRANT SELECT,INSERT,UPDATE,DELETE ON TABLE clinic.hub_ghtk_webhook_event TO be_app;

CREATE TABLE IF NOT EXISTS clinic.hub_misa_config (
    clinic_id uuid NOT NULL,
    mode text DEFAULT 'sandbox' NOT NULL,
    client_id_cipher text,
    client_id_masked text,
    access_code_cipher text,
    org_company_code text DEFAULT '' NOT NULL,
    branch_id text,
    stock_id text,
    status text DEFAULT 'not_configured' NOT NULL,
    access_token_cipher text,
    token_expires_at timestamp with time zone,
    last_error text,
    updated_at timestamp with time zone DEFAULT now(),
    CONSTRAINT hub_misa_config_pkey PRIMARY KEY (clinic_id),
    CONSTRAINT hub_misa_config_clinic_id_fkey FOREIGN KEY (clinic_id) REFERENCES clinic.clinic(id)
);

GRANT SELECT,INSERT,UPDATE,DELETE ON TABLE clinic.hub_misa_config TO be_app;

CREATE TABLE IF NOT EXISTS clinic.hub_misa_voucher (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    clinic_id uuid NOT NULL,
    ref_no text NOT NULL,
    misa_ref_no text,
    order_id uuid NOT NULL,
    patient_id uuid,
    patient_code text,
    patient_name text,
    customer_code text,
    status text DEFAULT 'pending' NOT NULL,
    total_vnd bigint DEFAULT 0 NOT NULL,
    received_vnd bigint DEFAULT 0 NOT NULL,
    lines_json jsonb DEFAULT '[]'::jsonb NOT NULL,
    error text,
    attempts integer DEFAULT 0 NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    synced_at timestamp with time zone,
    CONSTRAINT hub_misa_voucher_pkey PRIMARY KEY (id),
    CONSTRAINT hub_misa_voucher_ref_no_key UNIQUE (ref_no),
    CONSTRAINT hub_misa_voucher_order_id_key UNIQUE (order_id),
    CONSTRAINT hub_misa_voucher_clinic_id_fkey FOREIGN KEY (clinic_id) REFERENCES clinic.clinic(id)
);

CREATE INDEX IF NOT EXISTS hub_misa_voucher_created_idx
    ON clinic.hub_misa_voucher USING btree (clinic_id, created_at DESC);
CREATE INDEX IF NOT EXISTS hub_misa_voucher_status_idx
    ON clinic.hub_misa_voucher USING btree (clinic_id, status);
CREATE INDEX IF NOT EXISTS hub_misa_voucher_patient_idx
    ON clinic.hub_misa_voucher USING btree (clinic_id, patient_id) WHERE patient_id IS NOT NULL;

GRANT SELECT,INSERT,UPDATE,DELETE ON TABLE clinic.hub_misa_voucher TO be_app;

CREATE TABLE IF NOT EXISTS clinic.hub_rx_record (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    clinic_id uuid NOT NULL,
    patient_id uuid,
    code text NOT NULL,
    patient_name text DEFAULT '' NOT NULL,
    diagnosis_code text DEFAULT '' NOT NULL,
    diagnosis_name text DEFAULT '' NOT NULL,
    drug_count integer DEFAULT 0 NOT NULL,
    prescribed_at timestamp with time zone DEFAULT now() NOT NULL,
    status text DEFAULT 'sending' NOT NULL,
    portal_message text,
    submitted_by_id uuid,
    submitted_by_name text,
    payload_json jsonb DEFAULT '{}'::jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    submitted_at timestamp with time zone,
    CONSTRAINT hub_rx_record_pkey PRIMARY KEY (id),
    CONSTRAINT hub_rx_record_code_key UNIQUE (code),
    CONSTRAINT hub_rx_record_clinic_id_fkey FOREIGN KEY (clinic_id) REFERENCES clinic.clinic(id)
);

CREATE INDEX IF NOT EXISTS hub_rx_record_created_idx
    ON clinic.hub_rx_record USING btree (clinic_id, created_at DESC);
CREATE INDEX IF NOT EXISTS hub_rx_record_status_idx
    ON clinic.hub_rx_record USING btree (clinic_id, status);
CREATE INDEX IF NOT EXISTS hub_rx_record_patient_idx
    ON clinic.hub_rx_record USING btree (clinic_id, patient_id) WHERE patient_id IS NOT NULL;

GRANT SELECT,INSERT,UPDATE,DELETE ON TABLE clinic.hub_rx_record TO be_app;

CREATE TABLE IF NOT EXISTS clinic.hub_crm_link (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    clinic_id uuid NOT NULL,
    account_key text NOT NULL,
    channel_name text,
    thread_id text NOT NULL,
    peer_name text,
    patient_id uuid NOT NULL,
    linked_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT hub_crm_link_pkey PRIMARY KEY (id),
    CONSTRAINT hub_crm_link_thread_key UNIQUE (clinic_id, account_key, thread_id),
    CONSTRAINT hub_crm_link_clinic_id_fkey FOREIGN KEY (clinic_id) REFERENCES clinic.clinic(id),
    CONSTRAINT hub_crm_link_clinic_id_patient_id_fkey FOREIGN KEY (clinic_id, patient_id)
        REFERENCES clinic.patient(clinic_id, id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS hub_crm_link_patient_idx
    ON clinic.hub_crm_link USING btree (clinic_id, patient_id);
CREATE INDEX IF NOT EXISTS hub_crm_link_linked_idx
    ON clinic.hub_crm_link USING btree (clinic_id, linked_at DESC);

GRANT SELECT,INSERT,UPDATE,DELETE ON TABLE clinic.hub_crm_link TO be_app;

CREATE TABLE IF NOT EXISTS clinic.hub_photo_push (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    clinic_id uuid NOT NULL,
    account_key text NOT NULL,
    thread_id text NOT NULL,
    patient_id uuid NOT NULL,
    media_id uuid NOT NULL,
    caption text,
    purpose text,
    status text DEFAULT 'sending' NOT NULL,
    pushed_at timestamp with time zone DEFAULT now() NOT NULL,
    pema_message_id text,
    pema_photo_id text,
    CONSTRAINT hub_photo_push_pkey PRIMARY KEY (id),
    CONSTRAINT hub_photo_push_clinic_id_fkey FOREIGN KEY (clinic_id) REFERENCES clinic.clinic(id)
);

CREATE INDEX IF NOT EXISTS hub_photo_push_pushed_idx
    ON clinic.hub_photo_push USING btree (clinic_id, pushed_at DESC);
CREATE INDEX IF NOT EXISTS hub_photo_push_patient_idx
    ON clinic.hub_photo_push USING btree (clinic_id, patient_id, pushed_at DESC);
CREATE INDEX IF NOT EXISTS hub_photo_push_thread_idx
    ON clinic.hub_photo_push USING btree (clinic_id, account_key, thread_id, pushed_at DESC);

GRANT SELECT,INSERT,UPDATE,DELETE ON TABLE clinic.hub_photo_push TO be_app;
