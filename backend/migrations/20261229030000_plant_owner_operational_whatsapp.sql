-- Plant-owner utility alerts: independent of the Central Admin destination and marketing.
-- No historical backfill; no external calls from business transactions.
CREATE TABLE plant_owner_whatsapp_preferences (
    owner_id UUID PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    phone TEXT NOT NULL CHECK (phone ~ '^[1-9][0-9]{9,14}$'),
    enabled BOOLEAN NOT NULL DEFAULT FALSE,
    consented_at TIMESTAMPTZ,
    challenge UUID UNIQUE,
    challenge_expires_at TIMESTAMPTZ,
    CHECK (NOT enabled OR consented_at IS NOT NULL)
);

CREATE TABLE plant_owner_whatsapp_outbox (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    plant_id UUID NOT NULL REFERENCES rmc_plants(id) ON DELETE CASCADE,
    owner_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    consented_at TIMESTAMPTZ NOT NULL,
    source TEXT NOT NULL,
    entity_id UUID NOT NULL,
    event TEXT NOT NULL,
    reference TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'PENDING' CHECK (status IN
      ('PENDING','SENDING','ACCEPTED','SENT','DELIVERED','READ','FAILED','UNCERTAIN','SUPPRESSED','EXPIRED')),
    attempts INT NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    attempted_at TIMESTAMPTZ,
    provider_id VARCHAR(200) UNIQUE,
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE(plant_id,source,entity_id,event)
);
CREATE INDEX owner_whatsapp_due_idx ON plant_owner_whatsapp_outbox(next_attempt_at,id)
    WHERE status='PENDING';

-- Resolve from the authenticated account owner, NOT a public plant phone,
-- admin notification recipient, user-supplied recipient or Google listing.
CREATE VIEW plant_owner_whatsapp_eligible AS
SELECT p.id AS plant_id, p.owner_id, p.name AS plant_name, s.phone, s.consented_at
FROM rmc_plants p
JOIN users u ON u.id=p.owner_id
JOIN plant_owner_whatsapp_preferences s ON s.owner_id=u.id
WHERE p.is_active AND u.is_active AND u.role IN ('owner','plant_owner')
  AND s.enabled AND s.phone=ltrim(u.phone,'+')
  AND EXISTS (SELECT 1 FROM plant_listing_requests r WHERE r.plant_id=p.id AND r.status='APPROVED')
  AND NOT EXISTS (SELECT 1 FROM play_review_fixtures f WHERE f.plant_id=p.id OR f.user_id=u.id);

CREATE FUNCTION revoke_owner_whatsapp_on_identity_change() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    UPDATE plant_owner_whatsapp_preferences
    SET enabled=FALSE,challenge=NULL,challenge_expires_at=NULL
    WHERE owner_id=NEW.id;
    RETURN NEW;
END;
$$;
CREATE TRIGGER owner_whatsapp_identity_change AFTER UPDATE OF phone,role,is_active ON users
FOR EACH ROW WHEN (OLD.phone IS DISTINCT FROM NEW.phone OR OLD.role IS DISTINCT FROM NEW.role
    OR OLD.is_active IS DISTINCT FROM NEW.is_active)
EXECUTE FUNCTION revoke_owner_whatsapp_on_identity_change();

CREATE FUNCTION enqueue_plant_owner_whatsapp(
    p_plant UUID,p_source TEXT,p_entity UUID,p_event TEXT,p_reference TEXT
) RETURNS VOID LANGUAGE sql AS $$
    INSERT INTO plant_owner_whatsapp_outbox(plant_id,owner_id,consented_at,source,entity_id,event,reference)
    SELECT plant_id,owner_id,consented_at,p_source,p_entity,p_event,
           COALESCE(NULLIF(left(regexp_replace(p_reference,'[[:space:][:cntrl:]]+',' ','g'),100),''),p_entity::text)
    FROM plant_owner_whatsapp_eligible WHERE plant_id=p_plant
    ON CONFLICT(plant_id,source,entity_id,event) DO NOTHING;
$$;

CREATE FUNCTION capture_plant_owner_whatsapp() RETURNS TRIGGER LANGUAGE plpgsql AS $$
DECLARE
    n JSONB := to_jsonb(NEW);
    o JSONB := '{}'::jsonb;
    plant UUID := (n->>'plant_id')::uuid;
    entity UUID := (n->>'id')::uuid;
    customer UUID := (n->>'customer_id')::uuid;
    ref TEXT := COALESCE(n->>'order_number',n->>'quotation_number',n->>'invoice_number',
                         n->>'request_number',entity::text);
    curr TEXT := upper(COALESCE(n->>'status',''));
    prev TEXT;
    event_name TEXT;
BEGIN
    IF TG_OP='UPDATE' THEN o:=to_jsonb(OLD); END IF;
    prev:=upper(COALESCE(o->>'status',''));
    IF TG_TABLE_NAME='order_loads' THEN
        SELECT ord.plant_id,ord.customer_id,ord.order_number||' / load '||(n->>'load_number')
          INTO plant,customer,ref FROM orders ord WHERE ord.id=(n->>'order_id')::uuid;
    END IF;
    IF plant IS NULL OR EXISTS (SELECT 1 FROM play_review_fixtures f
                                WHERE f.plant_id=plant OR f.user_id=customer) THEN
        RETURN NEW;
    END IF;
    CASE TG_TABLE_NAME
      WHEN 'orders' THEN
        IF curr='PENDING' AND (TG_OP='INSERT' OR prev='DRAFT') THEN
            event_name:='New customer order';
        ELSIF TG_OP='UPDATE' AND prev<>curr AND prev<>'DRAFT' AND curr IN
          ('CONFIRMED','ACCEPTED','REJECTED','CANCELLED','SCHEDULED','IN_PRODUCTION','PRODUCED',
           'DISPATCHED','IN_TRANSIT','DELIVERED','COMPLETED') THEN
            event_name:='Order '||curr;
        END IF;
        IF TG_OP='UPDATE' AND upper(COALESCE(o->>'payment_status',''))<>
           upper(COALESCE(n->>'payment_status','')) AND upper(n->>'payment_status')='PAID' THEN
            PERFORM enqueue_plant_owner_whatsapp(plant,TG_TABLE_NAME,entity,'Order payment confirmed',ref);
        END IF;
      WHEN 'plant_order_review_requests' THEN
        IF TG_OP='INSERT' AND curr='PENDING_ADMIN_REVIEW' THEN event_name:='New order request - admin review pending';
        ELSIF TG_OP='UPDATE' AND curr<>prev THEN event_name:='Order request '||curr; END IF;
      WHEN 'customer_provisional_requests' THEN
        IF TG_OP='INSERT' AND curr='PENDING_KYC' THEN event_name:='New provisional request - customer KYC pending';
        ELSIF TG_OP='UPDATE' AND curr<>prev AND curr IN ('CONVERTED','CANCELLED','EXPIRED') THEN event_name:='Provisional request '||curr; END IF;
      WHEN 'customer_quotation_requests' THEN
        IF TG_OP='INSERT' AND curr IN ('PENDING','REQUESTED') THEN event_name:='New quotation request';
        ELSIF TG_OP='UPDATE' AND curr<>prev AND curr IN ('DECLINED','CANCELLED') THEN event_name:='Quotation request '||curr; END IF;
      WHEN 'plant_quotations' THEN
        IF curr<>prev AND curr IN ('SENT','ACCEPTED','DECLINED','REJECTED','EXPIRED','ORDER_CREATED') THEN event_name:='Quotation '||curr; END IF;
      WHEN 'order_loads' THEN
        IF curr<>prev AND curr IN ('DISPATCHED','EN_ROUTE','ARRIVED','POURING','DELIVERED','COMPLETED','RETURNED','CANCELLED') THEN
            event_name:='Load '||curr;
        END IF;
      WHEN 'plant_invoices' THEN
        IF curr<>prev AND curr='ISSUED' THEN event_name:='Invoice issued';
        ELSIF TG_OP='UPDATE' AND curr<>prev AND curr='CANCELLED' THEN event_name:='Invoice cancelled'; END IF;
      WHEN 'plant_payments' THEN
        IF TG_OP='INSERT' THEN event_name:='Payment recorded'; END IF;
      WHEN 'driver_sos_alerts' THEN
        IF curr<>prev AND curr IN ('OPEN','RESPONDING','RESOLVED') THEN event_name:='Safety incident '||curr; END IF;
      WHEN 'plant_listing_requests' THEN
        IF curr<>prev AND curr='APPROVED' THEN event_name:='Plant onboarding approved'; END IF;
      WHEN 'plant_plan_subscriptions' THEN
        IF curr<>prev AND curr IN ('ACTIVE','EXPIRED','CANCELLED') THEN event_name:='Plant subscription '||curr; END IF;
      ELSE RETURN NEW;
    END CASE;
    IF event_name IS NOT NULL THEN
        PERFORM enqueue_plant_owner_whatsapp(plant,TG_TABLE_NAME,entity,event_name,ref);
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER owner_whatsapp_orders AFTER INSERT OR UPDATE OF status,payment_status ON orders
FOR EACH ROW EXECUTE FUNCTION capture_plant_owner_whatsapp();
CREATE TRIGGER owner_whatsapp_review AFTER INSERT OR UPDATE OF status ON plant_order_review_requests
FOR EACH ROW EXECUTE FUNCTION capture_plant_owner_whatsapp();
CREATE TRIGGER owner_whatsapp_provisional AFTER INSERT OR UPDATE OF status ON customer_provisional_requests
FOR EACH ROW EXECUTE FUNCTION capture_plant_owner_whatsapp();
CREATE TRIGGER owner_whatsapp_rfq AFTER INSERT OR UPDATE OF status ON customer_quotation_requests
FOR EACH ROW EXECUTE FUNCTION capture_plant_owner_whatsapp();
CREATE TRIGGER owner_whatsapp_quotes AFTER INSERT OR UPDATE OF status ON plant_quotations
FOR EACH ROW EXECUTE FUNCTION capture_plant_owner_whatsapp();
CREATE TRIGGER owner_whatsapp_loads AFTER INSERT OR UPDATE OF status ON order_loads
FOR EACH ROW EXECUTE FUNCTION capture_plant_owner_whatsapp();
CREATE TRIGGER owner_whatsapp_invoices AFTER INSERT OR UPDATE OF status ON plant_invoices
FOR EACH ROW EXECUTE FUNCTION capture_plant_owner_whatsapp();
CREATE TRIGGER owner_whatsapp_payments AFTER INSERT ON plant_payments
FOR EACH ROW EXECUTE FUNCTION capture_plant_owner_whatsapp();
CREATE TRIGGER owner_whatsapp_incidents AFTER INSERT OR UPDATE OF status ON driver_sos_alerts
FOR EACH ROW EXECUTE FUNCTION capture_plant_owner_whatsapp();
CREATE TRIGGER owner_whatsapp_onboarding AFTER INSERT OR UPDATE OF status ON plant_listing_requests
FOR EACH ROW EXECUTE FUNCTION capture_plant_owner_whatsapp();
CREATE TRIGGER owner_whatsapp_subscription AFTER INSERT OR UPDATE OF status ON plant_plan_subscriptions
FOR EACH ROW EXECUTE FUNCTION capture_plant_owner_whatsapp();
