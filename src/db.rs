//! Cliente HTTP de rqlite: SQLite sobre HTTP con Basic Auth.
//!
//! El backend no abre archivos SQLite. Las lecturas van a `POST /db/query` y
//! las escrituras a `POST /db/execute`; los lotes atómicos usan
//! `POST /db/execute?transaction`.
//!
//! rqlite responde `200` incluso cuando una sentencia falla: el error viaja en
//! `results[i].error`. Por eso cada respuesta se inspecciona sentencia a
//! sentencia y un lote transaccional se considera fallido si alguna trae error.

use std::{fmt, sync::Arc, time::Duration};

use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;

use crate::error::AppError;

/// Tiempo máximo de una llamada al nodo rqlite (sin `RQLITE_TIMEOUT_MS`).
const TIMEOUT: Duration = Duration::from_secs(5);
/// Tamaño máximo del cuerpo de error que se registra en los logs.
const MAX_ERROR_BODY: usize = 512;

/// Cliente clonable: comparte el pool de conexiones y las credenciales.
#[derive(Clone)]
pub struct Db {
    http: Client,
    base: Arc<str>,
    auth: Option<Arc<Auth>>,
}

#[derive(Clone)]
struct Auth {
    user: String,
    password: String,
}

/// Resultado de una operación contra rqlite.
pub type DbResult<T> = Result<T, DbError>;

/// Clase de fallo del cliente.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbErrorKind {
    /// Violación de unicidad (SKU o slug duplicado).
    Unique,
    /// Otra restricción de SQLite (FK, NOT NULL, CHECK).
    Constraint,
    /// Error SQL genérico (columna/tabla inexistente, sintaxis).
    Sql,
    /// El nodo no responde o devuelve un estado no esperado.
    Transport,
    /// Credenciales rechazadas (HTTP 401).
    Auth,
    /// Respuesta con una forma inesperada.
    Decode,
}

/// Fallo de base de datos con su clase para mapear a códigos de la API.
#[derive(Debug)]
pub struct DbError {
    pub kind: DbErrorKind,
    pub message: String,
}

impl DbError {
    fn new(kind: DbErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// ¿El fallo es una violación de unicidad?
    pub fn is_unique(&self) -> bool {
        self.kind == DbErrorKind::Unique
    }
}

impl fmt::Display for DbError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:?}: {}", self.kind, self.message)
    }
}

impl std::error::Error for DbError {}

impl From<DbError> for AppError {
    fn from(error: DbError) -> Self {
        AppError::internal(&error.message)
    }
}

/// Una sentencia rqlite: SQL y sus argumentos posicionales.
#[derive(Debug, Clone)]
pub struct Statement {
    pub sql: String,
    pub params: Vec<Value>,
}

impl Statement {
    pub fn new(sql: impl Into<String>, params: Vec<Value>) -> Self {
        Self {
            sql: sql.into(),
            params,
        }
    }

    fn into_json(self) -> Value {
        let mut statement = Vec::with_capacity(self.params.len() + 1);
        statement.push(Value::String(self.sql));
        statement.extend(self.params);
        Value::Array(statement)
    }
}

/// Fila devuelta por `/db/query`, accesible por posición.
#[derive(Debug, Clone)]
pub struct Row {
    values: Vec<Value>,
}

impl Row {
    pub fn i64(&self, index: usize) -> DbResult<i64> {
        self.values
            .get(index)
            .and_then(Value::as_i64)
            .ok_or_else(|| self.decode(index, "entero"))
    }

    pub fn opt_i64(&self, index: usize) -> DbResult<Option<i64>> {
        match self.values.get(index) {
            Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_i64()
                .map(Some)
                .ok_or_else(|| self.decode(index, "entero o null")),
            None => Err(self.decode(index, "entero o null")),
        }
    }

    pub fn string(&self, index: usize) -> DbResult<String> {
        self.values
            .get(index)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| self.decode(index, "texto"))
    }

    pub fn opt_string(&self, index: usize) -> DbResult<Option<String>> {
        match self.values.get(index) {
            Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_str()
                .map(|text| Some(text.to_owned()))
                .ok_or_else(|| self.decode(index, "texto o null")),
            None => Err(self.decode(index, "texto o null")),
        }
    }

    pub fn f64(&self, index: usize) -> DbResult<f64> {
        self.values
            .get(index)
            .and_then(Value::as_f64)
            .ok_or_else(|| self.decode(index, "número"))
    }

    pub fn boolean(&self, index: usize) -> DbResult<bool> {
        self.i64(index).map(|value| value != 0)
    }

    /// Valor crudo de la columna (para volcados y comparaciones).
    pub fn value(&self, index: usize) -> Option<&Value> {
        self.values.get(index)
    }

    fn decode(&self, index: usize, expected: &str) -> DbError {
        DbError::new(
            DbErrorKind::Decode,
            format!(
                "la columna {index} no es {expected}: {:?}",
                self.values.get(index)
            ),
        )
    }
}

/// Resultado de `/db/query`: columnas y filas.
#[derive(Debug, Clone)]
pub struct QueryResult {
    columns: Vec<String>,
    rows: Vec<Row>,
}

impl QueryResult {
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn into_rows(self) -> Vec<Row> {
        self.rows
    }

    /// La única fila del resultado; `None` si no hay filas.
    pub fn one(mut self) -> Option<Row> {
        if self.rows.len() == 1 {
            self.rows.pop()
        } else {
            None
        }
    }
}

/// Resultado de `/db/execute` para una sentencia.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExecResult {
    pub last_insert_id: i64,
    pub rows_affected: i64,
}

impl Db {
    /// Construye el cliente desde el entorno:
    /// `RQLITE_URL`, `RQLITE_USER` y `RQLITE_PASSWORD`.
    pub fn from_env() -> Result<Self, String> {
        // Sin variable se usa la instancia PROPIA de métricas (4003),
        // nunca la del catálogo (4001): son bases distintas a propósito.
        let url =
            std::env::var("RQLITE_URL").unwrap_or_else(|_| "http://127.0.0.1:4003".to_owned());
        let user = std::env::var("RQLITE_USER").ok();
        let password = read_password();
        let timeout = std::env::var("RQLITE_TIMEOUT_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .map(|millis| Duration::from_millis(millis.clamp(500, 60_000)))
            .unwrap_or(TIMEOUT);
        Self::connect_with_timeout(&url, user.as_deref(), password.as_deref(), timeout)
    }

    /// Construye el cliente con una URL y credenciales explícitas.
    pub fn connect(url: &str, user: Option<&str>, password: Option<&str>) -> Result<Self, String> {
        Self::connect_with_timeout(url, user, password, TIMEOUT)
    }

    fn connect_with_timeout(
        url: &str,
        user: Option<&str>,
        password: Option<&str>,
        timeout: Duration,
    ) -> Result<Self, String> {
        let base = url.trim_end_matches('/');
        if !(base.starts_with("http://") || base.starts_with("https://")) {
            return Err(format!(
                "RQLITE_URL no soportada: se esperaba http(s)://host:puerto (llegó {url})"
            ));
        }
        let auth = match (user, password) {
            (Some(user), Some(password)) if !user.is_empty() => Some(Arc::new(Auth {
                user: user.to_owned(),
                password: password.to_owned(),
            })),
            _ => None,
        };
        let http = Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|error| format!("no se pudo crear el cliente HTTP de rqlite: {error}"))?;
        Ok(Self {
            http,
            base: Arc::from(base),
            auth,
        })
    }

    /// URL base configurada (sin barra final).
    pub fn base_url(&self) -> &str {
        &self.base
    }

    /// `POST /db/query`: lee una sentencia.
    pub async fn query(&self, sql: &str, params: Vec<Value>) -> DbResult<QueryResult> {
        let envelope = self
            .post("/db/query", vec![Statement::new(sql, params)])
            .await?;
        let raw = envelope.into_first()?;
        let mut rows = Vec::with_capacity(raw.values.len());
        for values in raw.values {
            rows.push(Row { values });
        }
        Ok(QueryResult {
            columns: raw.columns,
            rows,
        })
    }

    /// `POST /db/execute`: escribe una sentencia.
    pub async fn execute(&self, sql: &str, params: Vec<Value>) -> DbResult<ExecResult> {
        let envelope = self
            .post("/db/execute", vec![Statement::new(sql, params)])
            .await?;
        let raw = envelope.into_first()?;
        Ok(raw.exec())
    }

    /// `POST /db/execute?transaction`: lote atómico.
    pub async fn batch(&self, statements: Vec<Statement>) -> DbResult<Vec<ExecResult>> {
        let envelope = self.post("/db/execute?transaction", statements).await?;
        if let Some(error) = envelope.error {
            return Err(DbError::new(
                DbErrorKind::Sql,
                format!("lote rechazado por rqlite: {}", text_of(&error)),
            ));
        }
        let mut results = Vec::with_capacity(envelope.results.len());
        for (index, raw) in envelope.results.into_iter().enumerate() {
            if let Some(error) = raw.error_message() {
                return Err(DbError::new(
                    classify(&error),
                    format!("sentencia {index} del lote: {error}"),
                ));
            }
            results.push(raw.exec());
        }
        Ok(results)
    }

    async fn post(&self, path: &str, statements: Vec<Statement>) -> DbResult<Envelope> {
        let url = format!("{}{}", self.base, path);
        let body: Vec<Value> = statements.into_iter().map(Statement::into_json).collect();
        let mut request = self.http.post(&url).json(&body);
        if let Some(auth) = &self.auth {
            request = request.basic_auth(&auth.user, Some(&auth.password));
        }
        let response = request.send().await.map_err(|error| {
            DbError::new(
                DbErrorKind::Transport,
                format!("rqlite no responde en {url}: {error}"),
            )
        })?;
        let status = response.status();
        let text = response.text().await.map_err(|error| {
            DbError::new(
                DbErrorKind::Transport,
                format!("no se pudo leer la respuesta de rqlite: {error}"),
            )
        })?;
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(DbError::new(
                DbErrorKind::Auth,
                "rqlite rechazó las credenciales (HTTP 401); revisa RQLITE_USER y RQLITE_PASSWORD"
                    .to_owned(),
            ));
        }
        if !status.is_success() {
            return Err(DbError::new(
                DbErrorKind::Transport,
                format!("rqlite respondió {status} en {path}: {}", truncate(&text)),
            ));
        }
        serde_json::from_str::<Envelope>(&text).map_err(|error| {
            DbError::new(
                DbErrorKind::Decode,
                format!("respuesta de rqlite inválida: {error}: {}", truncate(&text)),
            )
        })
    }
}

#[derive(Debug, Deserialize)]
struct Envelope {
    #[serde(default)]
    results: Vec<RawResult>,
    #[serde(default)]
    error: Option<Value>,
}

impl Envelope {
    fn into_first(self) -> DbResult<RawResult> {
        if let Some(error) = self.error {
            return Err(DbError::new(
                DbErrorKind::Sql,
                format!("rqlite rechazó la sentencia: {}", text_of(&error)),
            ));
        }
        let mut results = self.results;
        if results.len() != 1 {
            return Err(DbError::new(
                DbErrorKind::Decode,
                format!(
                    "se esperaba un resultado de rqlite y llegaron {}",
                    results.len()
                ),
            ));
        }
        let raw = results.remove(0);
        if let Some(error) = raw.error_message() {
            return Err(DbError::new(classify(&error), error));
        }
        Ok(raw)
    }
}

#[derive(Debug, Default, Deserialize)]
struct RawResult {
    #[serde(default)]
    columns: Vec<String>,
    #[serde(default)]
    values: Vec<Vec<Value>>,
    #[serde(default)]
    last_insert_id: i64,
    #[serde(default)]
    rows_affected: i64,
    #[serde(default)]
    error: Option<Value>,
    #[serde(default)]
    error_v2: Option<RawErrorV2>,
}

impl RawResult {
    fn error_message(&self) -> Option<String> {
        self.error
            .as_ref()
            .map(text_of)
            .or_else(|| self.error_v2.as_ref().map(|error| error.message.clone()))
    }

    fn exec(&self) -> ExecResult {
        ExecResult {
            last_insert_id: self.last_insert_id,
            rows_affected: self.rows_affected,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawErrorV2 {
    #[serde(default)]
    message: String,
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn classify(message: &str) -> DbErrorKind {
    if message.contains("UNIQUE constraint failed") {
        DbErrorKind::Unique
    } else if message.contains("constraint failed") {
        DbErrorKind::Constraint
    } else {
        DbErrorKind::Sql
    }
}

fn truncate(text: &str) -> String {
    if text.chars().count() <= MAX_ERROR_BODY {
        return text.to_owned();
    }
    let head: String = text.chars().take(MAX_ERROR_BODY).collect();
    format!("{head}…")
}

/// Contraseña de rqlite: archivo de secreto primero, variable después.
///
/// En contenedor se prefiere `RQLITE_PASSWORD_FILE` (por ejemplo
/// `/run/secrets/rqlite_password`) para que la contraseña no quede en el
/// entorno del proceso.
fn read_password() -> Option<String> {
    if let Ok(path) = std::env::var("RQLITE_PASSWORD_FILE") {
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                return Some(text.trim_end_matches(['\n', '\r']).to_owned());
            }
            Err(error) => {
                tracing::warn!(%path, %error, "no se pudo leer RQLITE_PASSWORD_FILE");
            }
        }
    }
    std::env::var("RQLITE_PASSWORD").ok()
}

/// Valor SQL a partir de un `Option<i64>` (null cuando falta).
pub fn optional(value: Option<i64>) -> Value {
    value.map_or(Value::Null, Value::from)
}

/// Marcadores posicionales `?,?,?` para una lista `IN`.
pub fn placeholders(count: usize) -> String {
    vec!["?"; count].join(",")
}
