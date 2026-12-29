# Plant owner WhatsApp operations

This is a separate one-to-one Utility channel. It never targets the central operator's number, a public Google contact, or a WhatsApp group.

## Owner activation
1. Admin approves onboarding and registers the owner's international mobile number.
2. During admin-assisted onboarding, Central Admin can record the owner's already-obtained operational WhatsApp authorization using the specific consent checkbox and audit reason. Existing approved plants can use Plant record > Record owner WhatsApp consent with the registered owner mobile and evidence note, protected by recent admin MFA. A phone number alone is not consent. This records a first-time preference and cannot overwrite an existing pause or STOP. A separate owner WhatsApp challenge is not required when this consent is recorded. Otherwise the owner signs in and opens Notifications > Plant WhatsApp alerts > Enable WhatsApp notifications.
3. For owner-initiated activation, the app opens the primary TrackMyRMC WhatsApp chat with a single-use command. The owner sends it from the registered number within 10 minutes and refreshes the app.
4. The signed primary Meta inbound webhook checks sender, challenge, current active owner account and approved plant association. Future approved plants under this account inherit the same consent. Merely entering a phone number, completing unrelated KYC, or granting push permissions is not consent.
5. The owner may pause through the app or send STOP PLANT ALERTS (STOP ALL/STOP also revoke). A mobile/role/active-state change revokes consent. Re-enable requires a fresh challenge.

## Event coverage
New direct orders, provisional and review requests, order status/cancellation, quotations, load dispatch/arrival/delivery, issued invoices, recorded payments and paid order transitions, plant safety incidents, subsequent onboarding approval, subscription status and a three-day renewal reminder. In-app welcome and optional welcome WhatsApp remain separate. A ledger entry and order payment confirmation are separate business events. No historical notification backfill. Synthetic Play reviewer records are excluded.

## Routing precedence
Active approved plants with an active owner account receive normal direct orders, provisional requests and quotation alerts in the owner channel only. Central Admin does not receive those routine alerts, even if the plant owner has not enabled WhatsApp; existing in-app owner and permitted staff notifications remain available. Central Admin continues to receive unlisted supplier enquiries, explicit admin-review requests, onboarding and other independent central workflows. Pending central alerts for owner-routed records are suppressed; no previously submitted message is recalled or replayed to an owner.

## Release checklist (not production changes)
- The primary production WABA returned `APPROVED`, `UTILITY`, `en_US` for `trackmyrmc_owner_plant_update` on 29 December 2026. Verify again before activation. Its exact approved body is:

  ```text
  *🏭 TrackMyRMC | Plant Operations Update*
  
  Dear Plant Owner,
  
  A new operational update has been recorded for your registered RMC plant.
  
  *Plant:* {{1}}
  *Activity:* {{2}}
  *Reference ID:* {{3}}
  
  Please open your TrackMyRMC Plant Owner Dashboard to review the complete details and take the necessary action.
  
  This is an automated service notification regarding your registered plant.
  
  *TrackMyRMC — Digital Plant Management*
  ```

  Positional variables are plant name, activity, reference ID. Examples: "ABC RMC Plant", "New customer order", "RMC-EXAMPLE-001". Body only; no header, footer, buttons or other components.
- In the existing deployment app secret, set `OWNER_OPERATIONAL_WHATSAPP_ENABLED=true` and `OWNER_OPERATIONAL_WHATSAPP_NUMBER` to the primary sender's public international digits (not its Meta phone-number ID). Default is false. Keep existing Meta token and verified webhook configuration. Check actual primary sender number and template approval before activation.
- Run formatting, backend PostgreSQL and frontend CI, verify migration ordering, and follow existing protected branch and AWS deployment approval.
- With a consenting test owner, validate one real event at a time, including signed delivered/read receipt. No automatic retry of ambiguous POST; only proven HTTP 429 gets bounded retries. Failed/uncertain are visible to owner in-app; transactions are not changed.
- New messages use the current owner association and consent generation checked at queue time and delivery. An in-flight request already submitted to Meta cannot be recalled. Old queued events cannot move to a new owner/phone. No group support or claims of existing group automation.

The release does not expose provider-destination configuration to owners; group support needs separate Meta eligibility review. Existing owner-specific welcome consent does not imply consent to operational alerts.
