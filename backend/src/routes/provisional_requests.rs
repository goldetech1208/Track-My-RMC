//! Nonbinding requests are isolated from operational orders and never reserve capacity.
use crate::{
    auth::{middleware::check_role, AuthUser},
    error::AppError,
    state::AppState,
};
use axum::{
    extract::{Path, Query, State},
    Json,
};
use chrono::{NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

fn request_ttl_hours() -> i64 {
    std::env::var("TRACKMYRMC_PROVISIONAL_TTL_HOURS")
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(168)
        .clamp(24, 720)
}

pub async fn submit(
    State(state): State<AppState>,
    user: AuthUser,
    Path(draft_id): Path<Uuid>,
) -> Result<Json<Value>, AppError> {
    submit_request(state, user, draft_id, false).await
}

pub async fn submit_direct(
    State(state): State<AppState>,
    user: AuthUser,
    Path(draft_id): Path<Uuid>,
) -> Result<Json<Value>, AppError> {
    submit_request(state, user, draft_id, true).await
}

async fn submit_request(
    state: AppState,
    user: AuthUser,
    draft_id: Uuid,
    direct: bool,
) -> Result<Json<Value>, AppError> {
    check_role(&user, &["customer"])?;
    let status = if direct {
        "PENDING_PRICING"
    } else {
        "PENDING_KYC"
    };
    let mut tx = state.db.begin().await?;
    let snapshot: Value = sqlx::query_scalar("SELECT d.form FROM customer_order_drafts d JOIN users u ON u.id=d.customer_id AND u.is_active AND u.role='customer' WHERE d.id=$1 AND d.customer_id=$2 FOR UPDATE OF d")
        .bind(draft_id).bind(user.user_id).fetch_optional(&mut *tx).await?
        .ok_or_else(|| AppError::NotFound("Draft not found".into()))?;
    let form: super::customer_order_drafts::DraftForm = serde_json::from_value(snapshot.clone())
        .map_err(|_| AppError::Conflict("Draft needs to be edited before requesting".into()))?;
    let plant_id = form
        .plant_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| AppError::BadRequest("Select a plant".into()))?;
    let grade =
        crate::services::customer_order::canonical_grade(form.grade.as_deref().unwrap_or(""));
    if !crate::services::customer_order::supports_concrete_grade(&grade) {
        return Err(AppError::BadRequest(
            "Select a supported concrete grade".into(),
        ));
    }
    let qty: f64 = form
        .quantity
        .parse()
        .map_err(|_| AppError::BadRequest("Enter a valid quantity".into()))?;
    if !qty.is_finite()
        || qty <= 0.0
        || qty > 10000.0
        || (qty * 100.0 - (qty * 100.0).round()).abs() > 0.00001
    {
        return Err(AppError::BadRequest(
            "Quantity must be positive and have at most two decimals".into(),
        ));
    }
    let date = NaiveDate::parse_from_str(&form.date, "%Y-%m-%d")
        .map_err(|_| AppError::BadRequest("Enter a valid delivery date".into()))?;
    if date < Utc::now().date_naive()
        || form.time.as_deref().is_none_or(|s| s.trim().is_empty())
        || form.site_name.trim().is_empty()
        || form.address.trim().is_empty()
        || form.contact.trim().is_empty()
        || form.mobile.trim().is_empty()
    {
        return Err(AppError::BadRequest(
            "Delivery date, time, site, address and site contact are required".into(),
        ));
    }
    if let Some(site) = form.site_id.as_deref() {
        let site =
            Uuid::parse_str(site).map_err(|_| AppError::BadRequest("Invalid site".into()))?;
        let owned: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM customer_sites WHERE id=$1 AND customer_id=$2)",
        )
        .bind(site)
        .bind(user.user_id)
        .fetch_one(&mut *tx)
        .await?;
        if !owned {
            return Err(AppError::Forbidden(
                "Site does not belong to this customer".into(),
            ));
        }
    }
    if direct {
        sqlx::query("SELECT user_id FROM user_profiles WHERE user_id=$1 FOR UPDATE")
            .bind(user.user_id)
            .fetch_optional(&mut *tx)
            .await?;
        let verified: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users u JOIN user_profiles p ON p.user_id=u.id WHERE u.id=$1 AND u.is_active AND u.role='customer' AND lower(p.kyc_status)='verified' AND trim(COALESCE(u.phone,''))<>'' AND trim(COALESCE(p.verified_name,''))<>'' AND lower(regexp_replace(trim(p.verified_name),'[[:space:]]+',' ','g'))=lower(regexp_replace(trim(u.full_name),'[[:space:]]+',' ','g')))")
            .bind(user.user_id).fetch_one(&mut *tx).await?;
        if !verified {
            return Err(AppError::Forbidden("KYC_REQUIRED".into()));
        }
        if crate::routes::digilocker_kyc::live_approval_required() {
            let approved: bool =
                sqlx::query_scalar(crate::routes::digilocker_kyc::LIVE_APPROVAL_SQL)
                    .bind(user.user_id)
                    .fetch_one(&mut *tx)
                    .await?;
            if !approved {
                return Err(AppError::Forbidden("KYC_REQUIRED".into()));
            }
        }
        if form.quotation_id.is_some() {
            return Err(AppError::BadRequest(
                "Use the accepted quotation order flow for a quoted order".into(),
            ));
        }
    }
    let plant = sqlx::query("SELECT p.owner_id FROM rmc_plants p WHERE p.id=$1 AND p.is_active AND EXISTS(SELECT 1 FROM plant_listing_requests r WHERE r.plant_id=p.id AND r.status='APPROVED') AND NOT EXISTS(SELECT 1 FROM plant_admin_controls c WHERE c.plant_id=p.id AND (NOT c.discovery_visible OR (c.order_intake_mode NOT IN ('DIRECT','RFQ_ONLY') OR ($2 AND c.order_intake_mode<>'DIRECT')))) AND NOT EXISTS(SELECT 1 FROM google_plant_visibility_exclusions x WHERE x.place_id=p.google_place_id AND NOT x.is_visible) FOR SHARE")
        .bind(plant_id).bind(direct).fetch_optional(&mut *tx).await?
        .ok_or_else(|| AppError::Conflict("This plant is not accepting provisional requests".into()))?;
    if let Some(row) = sqlx::query("SELECT id,snapshot,status,expires_at>NOW() AS current FROM customer_provisional_requests WHERE customer_id=$1 AND draft_id=$2")
        .bind(user.user_id).bind(draft_id).fetch_optional(&mut *tx).await? {
        if row.get::<Value,_>("snapshot") != snapshot || row.get::<String,_>("status") != status || !row.get::<bool,_>("current") {
            return Err(AppError::Conflict("This request was already sent or expired. Save a new draft for a new request.".into()));
        }
        let id: Uuid = row.get("id");
        tx.commit().await?;
        return Ok(Json(json!({"id":id,"status":status})));
    }
    let id: Uuid = sqlx::query_scalar("INSERT INTO customer_provisional_requests(customer_id,draft_id,plant_id,snapshot,expires_at,status) VALUES($1,$2,$3,$4,NOW()+make_interval(hours => $5::int),$6) RETURNING id")
        .bind(user.user_id).bind(draft_id).bind(plant_id).bind(snapshot).bind(request_ttl_hours() as i32).bind(status).fetch_one(&mut *tx).await?;
    let (customer_title, customer_body, owner_title, owner_body) = if direct {
        (
            "Order request sent",
            "Your plant received your order request. Discuss pricing privately before confirming.",
            "New direct order request",
            "A verified customer sent a direct order request. Review the details and agree pricing privately.",
        )
    } else {
        (
            "Provisional request sent",
            "Your request is nonbinding. Complete verification and review the details before placing an order.",
            "New provisional request",
            "A customer sent a nonbinding request for your plant.",
        )
    };
    sqlx::query("INSERT INTO notifications(user_id,title,body,notification_type,reference_id) VALUES($1,$4,$5,'provisional_request',$2),($3,$6,$7,'provisional_request',$2)")
        .bind(user.user_id).bind(id.to_string()).bind(plant.get::<Uuid,_>("owner_id")).bind(customer_title).bind(customer_body).bind(owner_title).bind(owner_body).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO audit_logs(user_id,action,resource_type,resource_id,metadata) VALUES($1,'provisional_request.submit','provisional_request',$2,$3)")
        .bind(user.user_id).bind(id.to_string()).bind(json!({"plant_id":plant_id})).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"id":id,"status":status})))
}

#[derive(Deserialize)]
pub struct OwnerPlantQuery {
    plant_id: Option<Uuid>,
}

pub async fn owner_list(
    State(state): State<AppState>,
    user: AuthUser,
    Query(query): Query<OwnerPlantQuery>,
) -> Result<Json<Value>, AppError> {
    check_role(&user, &["owner", "plant_owner"])?;
    let requests: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('id',r.id,'status',r.status,'private_price',r.private_price,'plant_name',p.name,'site_name',r.snapshot->>'site_name','address',r.snapshot->>'address','contact',r.snapshot->>'contact','mobile',r.snapshot->>'mobile','grade',r.snapshot->>'grade','quantity',r.snapshot->>'quantity','date',r.snapshot->>'date','time',r.snapshot->>'time','pump_required',r.snapshot->'pump_required','notes',r.snapshot->>'notes','plant_response',r.plant_response,'expires_at',r.expires_at) FROM customer_provisional_requests r JOIN rmc_plants p ON p.id=r.plant_id WHERE p.owner_id=$1 AND p.is_active AND ($2::uuid IS NULL OR p.id=$2) AND r.status IN ('PENDING_KYC','PENDING_PRICING') AND r.expires_at>NOW() AND NOT EXISTS(SELECT 1 FROM plant_admin_controls c WHERE c.plant_id=p.id AND c.order_intake_mode NOT IN ('DIRECT','RFQ_ONLY')) ORDER BY r.created_at DESC LIMIT 100")
        .bind(user.user_id).bind(query.plant_id).fetch_all(&state.db).await?;
    Ok(Json(json!({"requests":requests})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    message: String,
    private_price: Option<PrivatePrice>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrivatePrice {
    rate_per_m3: String,
    gst_rate: String,
    transport_amount: String,
    pumping_amount: String,
}

impl PrivatePrice {
    fn validate(&self) -> Result<(), AppError> {
        use bigdecimal::BigDecimal;
        for (value, minimum, maximum) in [
            (&self.rate_per_m3, 0.01, 1_000_000.0),
            (&self.gst_rate, 0.0, 100.0),
            (&self.transport_amount, 0.0, 10_000_000.0),
            (&self.pumping_amount, 0.0, 10_000_000.0),
        ] {
            if value.len() > 20 || !value.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                return Err(AppError::BadRequest(
                    "Enter valid private price amounts (maximum two decimals)".into(),
                ));
            }
            let parsed = value.parse::<BigDecimal>().ok();
            let number = value.parse::<f64>().unwrap_or(f64::NAN);
            if value.len() > 20
                || !number.is_finite()
                || number < minimum
                || number > maximum
                || parsed.is_none_or(|v| v.round(2) != v)
            {
                return Err(AppError::BadRequest(
                    "Enter valid private price amounts (maximum two decimals)".into(),
                ));
            }
        }
        Ok(())
    }
}

pub async fn respond(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(input): Json<Response>,
) -> Result<Json<Value>, AppError> {
    check_role(&user, &["owner", "plant_owner"])?;
    let message = input.message.trim();
    if message.is_empty() || message.len() > 1000 {
        return Err(AppError::BadRequest(
            "Enter a response of at most 1000 characters".into(),
        ));
    }
    let mut tx = state.db.begin().await?;
    let row = sqlx::query("SELECT r.customer_id,r.plant_response,r.status,r.private_price FROM customer_provisional_requests r JOIN rmc_plants p ON p.id=r.plant_id WHERE r.id=$1 AND p.owner_id=$2 AND p.is_active AND r.status IN ('PENDING_KYC','PENDING_PRICING') AND r.expires_at>NOW() AND NOT EXISTS(SELECT 1 FROM plant_admin_controls c WHERE c.plant_id=p.id AND c.order_intake_mode NOT IN ('DIRECT','RFQ_ONLY')) FOR UPDATE OF r")
        .bind(id).bind(user.user_id).fetch_optional(&mut *tx).await?
        .ok_or_else(|| AppError::NotFound("Provisional request not available".into()))?;
    let price = if let Some(price) = input.private_price {
        if row.get::<String, _>("status") != "PENDING_PRICING" {
            return Err(AppError::BadRequest(
                "Private pricing is only available for direct order requests".into(),
            ));
        }
        price.validate()?;
        Some(json!(price))
    } else {
        row.get::<Option<Value>, _>("private_price")
    };
    if row.get::<Option<String>, _>("plant_response").as_deref() != Some(message)
        || row.get::<Option<Value>, _>("private_price") != price
    {
        sqlx::query("UPDATE customer_provisional_requests SET plant_response=$2,private_price=$3,updated_at=NOW() WHERE id=$1").bind(id).bind(message).bind(price).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO notifications(user_id,title,body,notification_type,reference_id) VALUES($1,'Plant response received','The plant responded to your nonbinding request. Open My Orders to review it.','provisional_response',$2)")
            .bind(row.get::<Uuid,_>("customer_id")).bind(id.to_string()).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO audit_logs(user_id,action,resource_type,resource_id) VALUES($1,'provisional_request.respond','provisional_request',$2)")
            .bind(user.user_id).bind(id.to_string()).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Json(json!({"success":true})))
}
