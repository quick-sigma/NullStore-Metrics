//! Validación de eventos de ingesta (F1).
//!
//! Contrato (fijado por tests/collect_contract.rs y docs/testing.md):
//! - La invalidación es POR EVENTO: la ruta cuenta accepted/duplicates/
//!   rejected y responde 202 aunque algunos eventos fallen.
//! - consent debe ser exactamente "granted"; ausente también rechaza.
//! - occurred_at debe estar en [now-30d, now+10min] (skew de reloj).
//! - props: objeto de hasta 32 claves ^[a-z][a-z0-9_]{0,31}$, sin claves
//!   de PII, hasta 1 KiB serializado.
//! - user_id del payload se ignora siempre: la identidad solo entra por
//!   /v1/identify (server-side).

use serde_json::{Map, Value};

use crate::clock;

pub const EVENT_NAMES: &[&str] = &[
    "page_view",
    "view_item_list",
    "select_item",
    "view_item",
    "add_to_cart",
    "remove_from_cart",
    "begin_checkout",
    "purchase",
];

const DENIED_PROP_KEYS: &[&str] = &[
    "email", "mail", "phone", "password", "passwd", "token", "secret", "credit", "card",
];

/// Ventana de aceptación de occurred_at, en segundos.
const MAX_FUTURE_SKEW_SECS: i64 = 10 * 60;
const MAX_AGE_SECS: i64 = 30 * 86_400;
/// Tamaño máximo de props serializado (bytes).
const MAX_PROPS_BYTES: usize = 1024;
/// Claves máximas de props.
const MAX_PROPS_KEYS: usize = 32;

/// Evento ya validado, listo para persistir.
#[derive(Debug, Clone)]
pub struct ParsedEvent {
    pub event_id: String,
    pub name: String,
    pub occurred_at: String,
    pub occurred_epoch: i64,
    pub session_id: String,
    pub anonymous_id: String,
    pub page_type: Option<String>,
    pub path: Option<String>,
    pub product_id: Option<i64>,
    pub variant_id: Option<i64>,
    pub list_id: Option<String>,
    pub position: Option<i64>,
    pub source: String,
    pub props: Value,
    pub device: Option<String>,
    pub browser: Option<String>,
    pub os: Option<String>,
    pub referrer_host: Option<String>,
    pub utm_source: Option<String>,
    pub utm_medium: Option<String>,
    pub utm_campaign: Option<String>,
}

fn req_string(event: &Map<String, Value>, key: &str) -> Result<String, String> {
    match event.get(key) {
        Some(Value::String(text)) if !text.is_empty() => Ok(text.clone()),
        _ => Err(format!("{key} debe ser un string no vacío")),
    }
}

fn opt_string(event: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match event.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        _ => Err(format!("{key} debe ser un string")),
    }
}

fn opt_id(event: &Map<String, Value>, key: &str) -> Result<Option<i64>, String> {
    match event.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_i64() {
            Some(id) if id > 0 => Ok(Some(id)),
            _ => Err(format!("{key} debe ser un entero positivo")),
        },
    }
}

fn opt_position(event: &Map<String, Value>) -> Result<Option<i64>, String> {
    match event.get("position") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_i64() {
            Some(pos) if pos >= 0 => Ok(Some(pos)),
            _ => Err("position debe ser un entero >= 0".to_owned()),
        },
    }
}

fn valid_prop_key(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    key.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !DENIED_PROP_KEYS.iter().any(|bad| key.contains(bad))
}

fn props_i64(props: &Map<String, Value>, key: &str) -> Option<i64> {
    props.get(key).and_then(Value::as_i64)
}

/// Valida un evento crudo (JSON). Err(String) = motivo de rechazo individual.
pub fn validate_event(raw: &Value, now_epoch: i64) -> Result<ParsedEvent, String> {
    let event = raw.as_object().ok_or("el evento debe ser un objeto")?;

    if event.get("consent").and_then(Value::as_str) != Some("granted") {
        return Err("consent debe ser granted".to_owned());
    }

    let name = req_string(event, "name")?;
    if !EVENT_NAMES.contains(&name.as_str()) {
        return Err(format!("evento desconocido: {name}"));
    }

    let occurred_at = req_string(event, "occurred_at")?;
    let occurred_epoch = clock::parse_rfc3339(&occurred_at)
        .ok_or_else(|| "occurred_at debe ser RFC 3339".to_owned())?;
    if occurred_epoch > now_epoch + MAX_FUTURE_SKEW_SECS {
        return Err("occurred_at en el futuro más allá del skew permitido".to_owned());
    }
    if occurred_epoch < now_epoch - MAX_AGE_SECS {
        return Err("occurred_at más viejo que la retención (30 días)".to_owned());
    }

    let props = match event.get("props") {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(props @ Value::Object(_)) => props.clone(),
        _ => return Err("props debe ser un objeto".to_owned()),
    };
    let props_map = props.as_object().expect("props objeto");
    if props_map.len() > MAX_PROPS_KEYS {
        return Err("props supera 32 claves".to_owned());
    }
    if props_map.keys().any(|key| !valid_prop_key(key)) {
        return Err("props con clave inválida o de PII".to_owned());
    }
    if serde_json::to_string(&props).map(|s| s.len()).unwrap_or(0) > MAX_PROPS_BYTES {
        return Err("props supera 1 KiB".to_owned());
    }

    let product_id = opt_id(event, "product_id")?;
    let variant_id = opt_id(event, "variant_id")?;
    let list_id = opt_string(event, "list_id")?;
    let position = opt_position(event)?;

    if let Some(ids) = props_map.get("product_ids") {
        let valid = ids
            .as_array()
            .is_some_and(|arr| arr.iter().all(|v| v.as_i64().is_some_and(|id| id > 0)));
        if !valid {
            return Err("props.product_ids debe ser un arreglo de enteros positivos".to_owned());
        }
    }
    if let Some(price) = props_i64(props_map, "price_clp")
        && price < 0
    {
        return Err("props.price_clp debe ser >= 0".to_owned());
    }

    match name.as_str() {
        "select_item" => {
            if product_id.is_none() {
                return Err("select_item requiere product_id".to_owned());
            }
            if list_id.as_deref().is_none_or(|s| s.is_empty()) {
                return Err("select_item requiere list_id".to_owned());
            }
            if position.is_none() {
                return Err("select_item requiere position".to_owned());
            }
        }
        "add_to_cart" | "remove_from_cart" => {
            if product_id.is_none() {
                return Err("se requiere product_id".to_owned());
            }
            match props_i64(props_map, "qty") {
                Some(qty) if qty > 0 => {}
                _ => return Err("props.qty debe ser un entero positivo".to_owned()),
            }
        }
        "purchase" => {
            let order_ok = matches!(
                props_map.get("order_id"),
                Some(Value::String(text)) if !text.is_empty()
            );
            if !order_ok {
                return Err("purchase requiere props.order_id".to_owned());
            }
            match props_i64(props_map, "revenue_clp") {
                Some(revenue) if revenue >= 0 => {}
                _ => return Err("purchase requiere props.revenue_clp >= 0".to_owned()),
            }
        }
        _ => {}
    }

    let source = opt_string(event, "source")?.unwrap_or_else(|| "web".to_owned());

    Ok(ParsedEvent {
        event_id: req_string(event, "event_id")?,
        name,
        occurred_at,
        occurred_epoch,
        session_id: req_string(event, "session_id")?,
        anonymous_id: req_string(event, "anonymous_id")?,
        page_type: opt_string(event, "page_type")?,
        path: opt_string(event, "path")?,
        product_id,
        variant_id,
        list_id,
        position,
        source,
        props,
        device: opt_string(event, "device")?,
        browser: opt_string(event, "browser")?,
        os: opt_string(event, "os")?,
        referrer_host: opt_string(event, "referrer")?
            .or_else(|| opt_string(event, "referrer_host").ok().flatten()),
        utm_source: opt_string(event, "utm_source")?,
        utm_medium: opt_string(event, "utm_medium")?,
        utm_campaign: opt_string(event, "utm_campaign")?,
    })
}
