//! Owner-specific transactional WhatsApp alerts, never marketing or authentication.
use crate::{error::AppError, state::AppState};
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

// Exact approved en_US body from the primary production WABA.
pub const TEMPLATE_BODY: &str = concat!(
    "*🏭 TrackMyRMC | Plant Operations Update*\n\n",
    "Dear Plant Owner,\n\n",
    "A new operational update has been recorded for your registered RMC plant.\n\n",
    "*Plant:* {{1}}\n*Activity:* {{2}}\n*Reference ID:* {{3}}\n\n",
    "Please open your TrackMyRMC Plant Owner Dashboard to review the complete details and take the necessary action.\n\n",
    "This is an automated service notification regarding your registered plant.\n\n",
    "*TrackMyRMC — Digital Plant Management*",
);

pub fn enabled() -> bool {
    std::env::var("OWNER_OPERATIONAL_WHATSAPP_ENABLED")
        .ok()
        .as_deref()
        == Some("true")
}

pub fn template_contract(item: &Value) -> bool {
    item["components"].as_array().is_some_and(|parts| {
        parts.len() == 1
            && parts[0]["type"] == "BODY"
            && parts[0]["text"].as_str() == Some(TEMPLATE_BODY)
    })
}

// Consent requires a current authenticated owner-generated challenge AND an
// inbound message from the exact registered international number on our primary
// Meta sender. No challenge is accepted by an unsigned/public route.
pub async fn apply_inbound(
    tx: &mut Transaction<'_, Postgres>,
    sender: &str,
    text: &str,
) -> Result<(), AppError> {
    if !(10..=15).contains(&sender.len())
        || sender.starts_with('0')
        || !sender.bytes().all(|b| b.is_ascii_digit())
    {
        return Ok(());
    }
    let text = text.trim();
    let upper = text
        .trim_end_matches(['.', '!', '?'])
        .trim()
        .to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "STOP PLANT ALERTS" | "STOP ALL" | "STOP" | "UNSUBSCRIBE" | "OPT OUT"
    ) {
        sqlx::query(
            "UPDATE plant_owner_whatsapp_preferences
             SET enabled=FALSE,challenge=NULL,challenge_expires_at=NULL WHERE phone=$1",
        )
        .bind(sender)
        .execute(&mut **tx)
        .await?;
        return Ok(());
    }
    let Some(challenge) = upper
        .strip_prefix("START PLANT ALERTS ")
        .and_then(|raw| Uuid::parse_str(raw).ok())
    else {
        return Ok(());
    };
    sqlx::query(
        "UPDATE plant_owner_whatsapp_preferences s SET enabled=TRUE,
         consented_at=NOW(),challenge=NULL,challenge_expires_at=NULL
         FROM users u WHERE s.owner_id=u.id AND s.phone=$1 AND ltrim(u.phone,'+')=$1
         AND s.challenge=$2 AND s.challenge_expires_at>NOW()
         AND u.is_active AND u.role IN ('owner','plant_owner')
         AND EXISTS(SELECT 1 FROM rmc_plants p JOIN plant_listing_requests r
                    ON r.plant_id=p.id AND r.status='APPROVED'
                    WHERE p.owner_id=u.id AND p.is_active)
         AND NOT EXISTS(SELECT 1 FROM play_review_fixtures f WHERE f.user_id=u.id)",
    )
    .bind(sender)
    .bind(challenge)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn preference(db: &PgPool, owner: Uuid) -> Result<Value, AppError> {
    let registered_suffix: Option<String> = sqlx::query_scalar(
        "SELECT right(ltrim(u.phone,'+'),4) FROM users u
         WHERE u.id=$1 AND u.is_active AND u.role IN ('owner','plant_owner')
         AND ltrim(u.phone,'+') ~ '^[1-9][0-9]{9,14}$'
         AND EXISTS(SELECT 1 FROM rmc_plants p JOIN plant_listing_requests r
                    ON r.plant_id=p.id AND r.status='APPROVED'
                    WHERE p.owner_id=u.id AND p.is_active)
         AND NOT EXISTS(SELECT 1 FROM play_review_fixtures f WHERE f.user_id=u.id)",
    )
    .bind(owner)
    .fetch_optional(db)
    .await?;
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM plant_owner_whatsapp_eligible WHERE owner_id=$1)",
    )
    .bind(owner)
    .fetch_one(db)
    .await?;
    let counts: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('pending',COUNT(*) FILTER(WHERE q.status IN ('PENDING','SENDING','ACCEPTED','SENT')),
         'delivered',COUNT(*) FILTER(WHERE q.status IN ('DELIVERED','READ')),
         'needs_review',COUNT(*) FILTER(WHERE q.status IN ('FAILED','UNCERTAIN')))
         FROM plant_owner_whatsapp_outbox q JOIN rmc_plants p ON p.id=q.plant_id
         WHERE q.owner_id=$1 AND p.owner_id=$1",
    )
    .bind(owner)
    .fetch_one(db)
    .await?;
    Ok(
        json!({"eligible":registered_suffix.is_some(),"registered_phone_suffix":registered_suffix,"enabled":active,"delivery_worker_enabled":enabled(),"delivery":counts}),
    )
}

pub async fn create_challenge(db: &PgPool, owner: Uuid) -> Result<Uuid, AppError> {
    let challenge = Uuid::new_v4();
    let result = sqlx::query(
        "INSERT INTO plant_owner_whatsapp_preferences(owner_id,phone,challenge,challenge_expires_at)
         SELECT u.id,ltrim(u.phone,'+'),$2,NOW()+INTERVAL '10 minutes' FROM users u
         WHERE u.id=$1 AND u.is_active AND u.role IN ('owner','plant_owner')
         AND ltrim(u.phone,'+') ~ '^[1-9][0-9]{9,14}$'
         AND EXISTS(SELECT 1 FROM rmc_plants p JOIN plant_listing_requests r
                    ON r.plant_id=p.id AND r.status='APPROVED'
                    WHERE p.owner_id=u.id AND p.is_active)
         AND NOT EXISTS(SELECT 1 FROM play_review_fixtures f WHERE f.user_id=u.id)
         ON CONFLICT(owner_id) DO UPDATE SET phone=EXCLUDED.phone,enabled=FALSE,
         challenge=EXCLUDED.challenge,challenge_expires_at=EXCLUDED.challenge_expires_at",
    )
    .bind(owner)
    .bind(challenge)
    .execute(db)
    .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::Forbidden(
            "An approved plant and a registered international mobile number are required".into(),
        ));
    }
    Ok(challenge)
}

pub async fn disable(db: &PgPool, owner: Uuid) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE plant_owner_whatsapp_preferences SET enabled=FALSE,challenge=NULL,
         challenge_expires_at=NULL WHERE owner_id=$1",
    )
    .bind(owner)
    .execute(db)
    .await?;
    Ok(())
}

async fn notice_failure(state: &AppState, id: Uuid) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO notifications(user_id,title,body,notification_type,reference_id)
         SELECT q.owner_id,'Plant WhatsApp delivery needs review',
         'An operational WhatsApp notification could not be confirmed. Check your notification settings.',
         'owner_whatsapp_delivery_review',q.id::text
         FROM plant_owner_whatsapp_outbox q JOIN rmc_plants p ON p.id=q.plant_id
         WHERE q.id=$1 AND q.owner_id=p.owner_id AND p.is_active
         AND NOT EXISTS(SELECT 1 FROM notifications n WHERE n.user_id=q.owner_id
           AND n.notification_type='owner_whatsapp_delivery_review' AND n.reference_id=q.id::text)",
    )
    .bind(id)
    .execute(&state.db)
    .await?;
    Ok(())
}

pub async fn tick(state: &AppState) -> Result<(), AppError> {
    if !enabled() || !state.config.environment.eq_ignore_ascii_case("production") {
        return Ok(());
    }
    let stale: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE plant_owner_whatsapp_outbox SET status='UNCERTAIN',last_error='provider_outcome_unknown'
         WHERE status='SENDING' AND attempted_at<NOW()-INTERVAL '5 minutes' RETURNING id",
    )
    .fetch_all(&state.db)
    .await?;
    for id in stale {
        notice_failure(state, id).await?;
    }
    sqlx::query(
        "UPDATE plant_owner_whatsapp_outbox SET status='EXPIRED' WHERE status='PENDING'
         AND created_at<NOW()-INTERVAL '24 hours'",
    )
    .execute(&state.db)
    .await?;
    // Daily entitlement check; one reminder per subscription and expiry date.
    // Ignore superseded periods when another active subscription covers the next day.
    sqlx::query(
        "INSERT INTO plant_owner_whatsapp_outbox(plant_id,owner_id,consented_at,source,entity_id,event,reference)
         SELECT s.plant_id,e.owner_id,e.consented_at,'subscription_renewal',s.id,
                'Subscription expires '||to_char(s.current_period_end AT TIME ZONE 'Asia/Kolkata','YYYY-MM-DD'),s.id::text
         FROM plant_plan_subscriptions s JOIN plant_owner_whatsapp_eligible e ON e.plant_id=s.plant_id
         WHERE s.status='ACTIVE' AND s.current_period_start<=NOW() AND s.current_period_end>NOW()
           AND s.current_period_end<=NOW()+INTERVAL '3 days'
           AND NOT EXISTS(SELECT 1 FROM plant_plan_subscriptions newer WHERE newer.plant_id=s.plant_id
             AND newer.status='ACTIVE' AND newer.current_period_start<=s.current_period_end
             AND newer.current_period_end>s.current_period_end)
         ON CONFLICT(plant_id,source,entity_id,event) DO NOTHING",
    )
    .execute(&state.db)
    .await?;
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM plant_owner_whatsapp_outbox
         WHERE status='PENDING' AND next_attempt_at<=NOW())",
    )
    .fetch_one(&state.db)
    .await?;
    if !pending {
        return Ok(());
    }
    let (Some(token), Some(sender), Some(waba)) = (
        state.config.meta_whatsapp_token.as_deref(),
        state.config.meta_whatsapp_phone_number_id.as_deref(),
        state.config.meta_whatsapp_waba_id.as_deref(),
    ) else {
        return Ok(());
    };
    let template = "trackmyrmc_owner_plant_update";
    let locale = "en_US";
    super::whatsapp_service::require_template_contract(
        state,
        waba,
        template,
        locale,
        "UTILITY",
        super::whatsapp_service::TemplateContract::OwnerOperational,
    )
    .await?;
    let url = crate::routes::admin_whatsapp::meta_graph_endpoint(
        &state.config.meta_graph_api_version,
        sender,
        "messages",
    )?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|_| AppError::InternalError("HTTP client unavailable".into()))?;
    for _ in 0..3 {
        let row: Option<(Uuid, i32)> = sqlx::query_as(
            "UPDATE plant_owner_whatsapp_outbox SET status='SENDING',attempts=attempts+1,attempted_at=NOW()
             WHERE id=(SELECT id FROM plant_owner_whatsapp_outbox WHERE status='PENDING'
              AND next_attempt_at<=NOW() ORDER BY created_at,id LIMIT 1 FOR UPDATE SKIP LOCKED)
             RETURNING id,attempts",
        )
        .fetch_optional(&state.db)
        .await?;
        let Some((id, attempts)) = row else { break };
        // Re-check membership, approval, current phone and exact consent generation.
        let details: Option<(String, String, String, String, String, Option<Value>)> =
            sqlx::query_as(
                "SELECT e.phone,e.plant_name,q.event,q.reference,q.source,r.snapshot
             FROM plant_owner_whatsapp_outbox q
             JOIN plant_owner_whatsapp_eligible e ON e.plant_id=q.plant_id
               AND e.owner_id=q.owner_id AND e.consented_at=q.consented_at
             LEFT JOIN customer_provisional_requests r ON q.source='customer_provisional_requests'
               AND r.id=q.entity_id AND r.plant_id=q.plant_id
             WHERE q.id=$1 AND q.status='SENDING'",
            )
            .bind(id)
            .fetch_optional(&state.db)
            .await?;
        let (status, error, provider_id) = if let Some(details) = details {
            let (phone, plant, event, reference, source, snapshot) = details;
            let activity = owner_activity(&source, &event, snapshot.as_ref());
            let params: Vec<Value> = [plant, activity, reference]
                .iter()
                .map(|arg| json!({"type":"text","text":clean_parameter(arg)}))
                .collect();
            let payload = json!({
                "messaging_product":"whatsapp","recipient_type":"individual","to":phone,
                "type":"template","biz_opaque_callback_data":format!("owner-operational/{id}"),
                "template":{"name":template,"language":{"code":locale},
                    "components":[{"type":"body","parameters":params}]}
            });
            match client
                .post(url.clone())
                .bearer_auth(token)
                .json(&payload)
                .send()
                .await
            {
                Ok(response) if response.status().is_success() => {
                    let result = response.json::<Value>().await.ok();
                    let provider_id = result
                        .as_ref()
                        .and_then(|v| v["messages"][0]["id"].as_str())
                        .filter(|id| super::whatsapp_service::valid_message_id(id))
                        .map(str::to_owned);
                    if provider_id.is_some() {
                        ("ACCEPTED", None, provider_id)
                    } else {
                        ("UNCERTAIN", Some("provider_outcome_unknown"), None)
                    }
                }
                Ok(response) if response.status().as_u16() == 429 && attempts < 3 => {
                    ("PENDING", Some("provider_rate_limited"), None)
                }
                Ok(response) if response.status().is_client_error() => {
                    ("FAILED", Some("provider_rejected"), None)
                }
                _ => ("UNCERTAIN", Some("provider_outcome_unknown"), None),
            }
        } else {
            ("SUPPRESSED", Some("recipient_no_longer_eligible"), None)
        };
        sqlx::query(
            "UPDATE plant_owner_whatsapp_outbox SET status=$2,last_error=$3,
             provider_id=COALESCE(provider_id,$4),next_attempt_at=NOW()+INTERVAL '2 minutes'
             WHERE id=$1 AND status='SENDING'",
        )
        .bind(id)
        .bind(status)
        .bind(error)
        .bind(provider_id)
        .execute(&state.db)
        .await?;
        if matches!(status, "FAILED" | "UNCERTAIN") {
            notice_failure(state, id).await?;
        }
    }
    Ok(())
}

// Use only the immutable order request snapshot and approved template variables.
// Never include customer contact information, site address or confidential rates.
fn owner_activity(source: &str, event: &str, snapshot: Option<&Value>) -> String {
    if source != "customer_provisional_requests"
        || event != "New customer order request - pricing pending"
    {
        return event.to_owned();
    }
    let title = "New Customer Order Request";
    let Some(snapshot) = snapshot else {
        return title.to_owned();
    };
    let grade = super::customer_order::canonical_grade(snapshot["grade"].as_str().unwrap_or(""));
    let qty = snapshot["quantity"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|q| q.is_finite() && *q > 0.0 && *q <= 10000.0);
    let date = snapshot["date"]
        .as_str()
        .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
    if let (true, Some(qty), Some(date)) = (
        super::customer_order::supports_concrete_grade(&grade),
        qty,
        date,
    ) {
        format!("{title} | Grade: {grade} | Quantity: {qty} m³ | Required date: {date}")
    } else {
        title.to_owned()
    }
}

fn clean_parameter(raw: &str) -> String {
    let text: String = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(180)
        .collect();
    if text.is_empty() {
        "Not provided".into()
    } else {
        text
    }
}

pub async fn mark_provider_status(
    state: &AppState,
    provider_id: &str,
    status: &str,
    callback: Option<&str>,
) -> Result<(), AppError> {
    if !super::whatsapp_service::valid_message_id(provider_id) {
        return Ok(());
    }
    let status = match status {
        "sent" => "SENT",
        "delivered" => "DELIVERED",
        "read" => "READ",
        "failed" => "FAILED",
        _ => return Ok(()),
    };
    let callback_id = callback
        .and_then(|v| v.strip_prefix("owner-operational/"))
        .and_then(|v| Uuid::parse_str(v).ok());
    let changed: Option<Uuid> = sqlx::query_scalar(
        "UPDATE plant_owner_whatsapp_outbox SET status=$2,provider_id=COALESCE(provider_id,$1),
         last_error=CASE WHEN $2='FAILED' THEN 'provider_reported_failed' ELSE NULL END
         WHERE (provider_id=$1 OR (id=$3 AND provider_id IS NULL AND status IN ('SENDING','UNCERTAIN')))
         AND (($2='SENT' AND status IN ('SENDING','UNCERTAIN','ACCEPTED'))
         OR ($2='DELIVERED' AND status IN ('SENDING','UNCERTAIN','ACCEPTED','SENT'))
         OR ($2='READ' AND status IN ('SENDING','UNCERTAIN','ACCEPTED','SENT','DELIVERED'))
         OR ($2='FAILED' AND status IN ('SENDING','UNCERTAIN','ACCEPTED','SENT')))
         RETURNING id",
    )
    .bind(provider_id)
    .bind(status)
    .bind(callback_id)
    .fetch_optional(&state.db)
    .await?;
    if let Some(id) = changed.filter(|_| status == "FAILED") {
        notice_failure(state, id).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn make_plant(db: &PgPool, phone: &str, code: &str, approved: bool) -> (Uuid, Uuid) {
        let owner: Uuid = sqlx::query_scalar(
            "INSERT INTO users(phone,hashed_password,full_name,role)
             VALUES($1,'test','Test owner','owner') RETURNING id",
        )
        .bind(phone)
        .fetch_one(db)
        .await
        .unwrap();
        let plant: Uuid = sqlx::query_scalar(
            "INSERT INTO rmc_plants(owner_id,name,code,latitude,longitude,address_line,city,state,pincode,contact_phone)
             VALUES($1,'Test plant',$2,19,73,'Test','Test','Test','0','0') RETURNING id",
        )
        .bind(owner)
        .bind(code)
        .fetch_one(db)
        .await
        .unwrap();
        if approved {
            sqlx::query(
                "INSERT INTO plant_listing_requests(name,address,lat,lng,status,plant_id)
                         VALUES('Test','Test',19,73,'APPROVED',$1)",
            )
            .bind(plant)
            .execute(db)
            .await
            .unwrap();
        }
        (owner, plant)
    }

    async fn inbound(db: &PgPool, phone: &str, command: &str) {
        let mut tx = db.begin().await.unwrap();
        apply_inbound(&mut tx, phone, command).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn counts(db: &PgPool, plant: Uuid) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM plant_owner_whatsapp_outbox WHERE plant_id=$1")
            .bind(plant)
            .fetch_one(db)
            .await
            .unwrap()
    }

    async fn invoice(db: &PgPool, plant: Uuid, reference: &str) {
        sqlx::query(
            "INSERT INTO plant_invoices(plant_id,invoice_number,subtotal_amount,tax_amount,total_amount)
             VALUES($1,$2,100,0,100)",
        )
        .bind(plant)
        .bind(reference)
        .execute(db)
        .await
        .unwrap();
    }

    #[sqlx::test]
    async fn owner_consent_is_number_bound_and_alerts_are_plant_scoped(db: PgPool) {
        let (owner, plant) = make_plant(&db, "919000000001", "P1", true).await;
        let (other, other_plant) = make_plant(&db, "919000000002", "P2", true).await;
        let (pending, _) = make_plant(&db, "919000000003", "P3", false).await;
        assert!(create_challenge(&db, pending).await.is_err());
        let challenge = create_challenge(&db, owner).await.unwrap();
        let command = format!("START PLANT ALERTS {challenge}");
        inbound(&db, "919000000002", &command).await;
        invoice(&db, plant, "BEFORE").await;
        assert_eq!(counts(&db, plant).await, 0);
        inbound(&db, "919000000001", &command).await;
        invoice(&db, plant, "AFTER").await;
        invoice(&db, other_plant, "OTHER").await;
        assert_eq!(counts(&db, plant).await, 1);
        assert_eq!(counts(&db, other_plant).await, 0);
        let recipient: Uuid = sqlx::query_scalar(
            "SELECT owner_id FROM plant_owner_whatsapp_outbox WHERE plant_id=$1",
        )
        .bind(plant)
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(recipient, owner);
        let (source, entity, event, reference): (String, Uuid, String, String) = sqlx::query_as(
            "SELECT source,entity_id,event,reference FROM plant_owner_whatsapp_outbox WHERE plant_id=$1"
        ).bind(plant).fetch_one(&db).await.unwrap();
        sqlx::query("SELECT enqueue_plant_owner_whatsapp($1,$2,$3,$4,$5)")
            .bind(plant)
            .bind(source)
            .bind(entity)
            .bind(event)
            .bind(reference)
            .execute(&db)
            .await
            .unwrap();
        assert_eq!(counts(&db, plant).await, 1);
        // A consumed challenge cannot enable again after an explicit STOP.
        inbound(&db, "919000000001", "STOP PLANT ALERTS").await;
        inbound(&db, "919000000001", &command).await;
        invoice(&db, plant, "STOPPED").await;
        assert_eq!(counts(&db, plant).await, 1);
        let challenge = create_challenge(&db, owner).await.unwrap();
        inbound(
            &db,
            "919000000001",
            &format!("START PLANT ALERTS {challenge}"),
        )
        .await;
        sqlx::query("UPDATE users SET phone='919000000004' WHERE id=$1")
            .bind(owner)
            .execute(&db)
            .await
            .unwrap();
        invoice(&db, plant, "CHANGED").await;
        assert_eq!(counts(&db, plant).await, 1);
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM plant_owner_whatsapp_eligible WHERE owner_id IN ($1,$2))",
        )
        .bind(owner)
        .bind(other)
        .fetch_one(&db)
        .await
        .unwrap();
        assert!(!active);
    }

    #[test]
    fn direct_order_whatsapp_is_not_a_quotation_and_omits_private_data() {
        let snapshot = json!({"grade":"M25","quantity":"6.00","date":"2026-12-30","mobile":"private","address":"private","rate":"9999"});
        let activity = owner_activity(
            "customer_provisional_requests",
            "New customer order request - pricing pending",
            Some(&snapshot),
        );
        assert_eq!(
            activity,
            "New Customer Order Request | Grade: M25 | Quantity: 6 m³ | Required date: 2026-12-30"
        );
        assert_eq!(
            owner_activity("customer_quotation_requests", "New quotation request", None),
            "New quotation request"
        );
    }

    #[test]
    fn owner_template_must_have_exact_utility_body() {
        assert!(template_contract(
            &json!({"components":[{"type":"BODY","text":TEMPLATE_BODY}]})
        ));
        assert!(!template_contract(
            &json!({"components":[{"type":"BODY","text":"Wrong {{1}}"}]})
        ));
        // The earlier draft was never the approved production template.
        let draft = "TrackMyRMC plant update for {{1}}: {{2}}. Reference: {{3}}. Open TrackMyRMC for details.";
        assert!(!template_contract(
            &json!({"components":[{"type":"BODY","text":draft}]})
        ));
        let reordered = TEMPLATE_BODY
            .replace("*Activity:* {{2}}", "*Activity:* {{3}}")
            .replace("*Reference ID:* {{3}}", "*Reference ID:* {{2}}");
        assert!(!template_contract(
            &json!({"components":[{"type":"BODY","text":reordered}]})
        ));
        assert!(!template_contract(
            &json!({"components":[{"type":"BODY","text":TEMPLATE_BODY},{"type":"HEADER","format":"IMAGE"}]})
        ));
    }
}
