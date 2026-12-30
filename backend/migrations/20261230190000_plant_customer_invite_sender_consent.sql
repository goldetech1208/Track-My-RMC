-- Fresh, explicit one-time invitation consent is scoped to the server-selected sender.
-- Do not backfill historical consent or grant central CRM campaign permission.
ALTER TABLE plant_customer_contacts ADD COLUMN sender_consent_at TIMESTAMPTZ;
ALTER TABLE plant_customer_contacts ADD CONSTRAINT plant_customer_invite_scoped_consent
    CHECK (sender_consent_at IS NULL OR (consent_at IS NOT NULL AND sender_phone_id IS NOT NULL AND sender_consent_at=consent_at));
