-- Direct order intake is independent of public rates; no financial order is created until confirmation.
ALTER TABLE customer_provisional_requests DROP CONSTRAINT customer_provisional_requests_status_check;
ALTER TABLE customer_provisional_requests ADD CONSTRAINT customer_provisional_requests_status_check
    CHECK (status IN ('PENDING_KYC','PENDING_PRICING','CONVERTED'));
ALTER TABLE customer_provisional_requests ADD COLUMN private_price JSONB
    CHECK (private_price IS NULL OR jsonb_typeof(private_price)='object');

CREATE OR REPLACE FUNCTION capture_plant_owner_whatsapp() RETURNS TRIGGER LANGUAGE plpgsql AS $$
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
        IF TG_OP='INSERT' AND curr='PENDING_PRICING' THEN event_name:='New customer order request - pricing pending';
        ELSIF TG_OP='INSERT' AND curr='PENDING_KYC' THEN event_name:='New provisional request - customer KYC pending';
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

