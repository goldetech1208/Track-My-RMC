-- Route registered plant operational events by plant ownership, not by
-- WhatsApp opt-in. Lack of owner consent must not redirect private plant work
-- to the Central Admin number; existing owner/staff in-app notices remain.
CREATE FUNCTION central_alert_is_owner_routed(p_source TEXT, p_entity UUID)
RETURNS BOOLEAN LANGUAGE sql AS $$
    SELECT EXISTS (
        SELECT 1
        FROM rmc_plants p JOIN users u ON u.id=p.owner_id
        WHERE p.is_active AND u.is_active AND u.role IN ('owner','plant_owner')
          AND EXISTS (SELECT 1 FROM plant_listing_requests r
                      WHERE r.plant_id=p.id AND r.status='APPROVED')
          AND p.id = CASE p_source
              WHEN 'orders' THEN (SELECT plant_id FROM orders WHERE id=p_entity)
              WHEN 'customer_provisional_requests' THEN
                  (SELECT plant_id FROM customer_provisional_requests WHERE id=p_entity)
              WHEN 'customer_quotation_requests' THEN
                  (SELECT plant_id FROM customer_quotation_requests WHERE id=p_entity)
              WHEN 'plant_quotations' THEN
                  (SELECT plant_id FROM plant_quotations WHERE id=p_entity)
              ELSE NULL::uuid
          END
    );
$$;

-- The original enqueue routine creates a central dashboard notice only when
-- INSERT RETURNING produces an ID. Returning NULL blocks both alert channels
-- without disturbing the independent owner outbox or the business transaction.
CREATE FUNCTION skip_owner_routed_central_alert() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF central_alert_is_owner_routed(NEW.source, NEW.entity_id) THEN
        RETURN NULL;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER central_alert_owner_route_guard
BEFORE INSERT ON central_operational_alerts
FOR EACH ROW EXECUTE FUNCTION skip_owner_routed_central_alert();

-- Never replay historical events to owners or retract accepted messages.
-- Suppress only unsent central alerts for currently owner-routed records.
UPDATE central_operational_alerts
SET status='SUPPRESSED',last_error='owner_routed',updated_at=NOW()
WHERE status='PENDING'
  AND source IN ('orders','customer_provisional_requests','customer_quotation_requests','plant_quotations')
  AND central_alert_is_owner_routed(source,entity_id);
