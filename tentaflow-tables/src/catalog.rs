// =============================================================================
// File: catalog.rs - Lakekeeper, the list of tables.
//
//       It lets in whoever shows a token of ours. TentaFlow uses it to set up
//       the place of the tables, to list them and to point a table at another
//       state of its files.
// =============================================================================

use std::sync::Arc;

use anyhow::{bail, Context, Result};
use bytes::Bytes;
use http::{header, Method, Request};
use http_body_util::Full;
use serde::Deserialize;
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;

use crate::decide::CATALOG;
use crate::door::Door;
use crate::issuer::{Issuer, FOR_CATALOG, ISSUER, OURSELVES};
use crate::secrets::StoreKey;
use crate::wire;

pub const NAME: &str = "catalog";
const PORT: u16 = 8181;
const MAX_ANSWER: usize = 64 * 1024 * 1024;
/// A dropped table can be taken back this long.
pub const DROPPED_KEPT_SECS: u64 = 7 * 24 * 3600;
/// The folder of the tables in the bucket; the programs' keys reach no other.
pub const FOLDER: &str = "tabele";

pub struct Catalog {
    door: Door,
    issuer: Arc<Issuer>,
}

/// Where the tables are.
pub struct Place<'a> {
    pub bucket: &'a str,
    pub region: &'a str,
    pub key: &'a StoreKey,
}

/// A table and the file that says what is in it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub schema: String,
    pub name: String,
    pub state: String,
}

/// A table somebody dropped and may still take back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropped {
    /// The end of the name of its folder.
    pub id: String,
    pub schema: String,
    pub name: String,
    /// RFC 3339, as the catalog has it.
    pub at: String,
}

impl Dropped {
    /// Until when (Unix ms) its files stay and it can be taken back; `None`
    /// when the time the catalog gave does not read.
    pub fn kept_until_ms(&self) -> Option<i64> {
        let at = time::OffsetDateTime::parse(&self.at, &Rfc3339).ok()?;
        let until = at + time::Duration::seconds(DROPPED_KEPT_SECS as i64);
        i64::try_from(until.unix_timestamp_nanos() / 1_000_000).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub kind: Kind,
    pub comment: Option<String>,
    pub required: bool,
}

/// What a column holds, as Trino calls it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Text,
    /// A number, a date, a truth value: the name of the type.
    Plain(String),
    Bytes,
    /// A list, a map or a record in a cell.
    Nested(&'static str),
    /// A file of the store, a record of [`FILE_FIELDS`]: where it is, its
    /// version and what it held then.
    File,
}

/// The fields of a column of files, each a text. Trino makes one with
/// `ROW(store varchar, bucket varchar, key varchar, version varchar,
/// sha256 varchar)`.
pub const FILE_FIELDS: [&str; 5] = ["store", "bucket", "key", "version", "sha256"];

/// Whether a column of an answer, of this type as Trino names it, holds files.
pub fn holds_files(kind: &str) -> bool {
    let kind = kind.replace('"', "").to_lowercase();
    let Some(fields) = kind.strip_prefix("row(").and_then(|k| k.strip_suffix(')')) else {
        return false;
    };
    let named = fields.split(',').map(|f| match f.trim().split_once(' ') {
        Some((name, "varchar")) => Some(name.to_string()),
        _ => None,
    });
    named
        .collect::<Option<Vec<_>>>()
        .is_some_and(|n| are_files(&n))
}

/// The names of a record's fields, each a text, are those of a file.
fn are_files(names: &[String]) -> bool {
    let mut names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut file = FILE_FIELDS;
    names.sort_unstable();
    file.sort_unstable();
    names == file
}

/// A state of a table: every change of its rows leaves one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub id: i64,
    pub made_ms: i64,
    /// `create` for the first state of the table, then `append`,
    /// `overwrite`, `delete`, `replace`.
    pub what: String,
    pub added_rows: Option<u64>,
    pub removed_rows: Option<u64>,
    pub rows: Option<u64>,
}

/// A table as its last state describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Described {
    pub comment: Option<String>,
    pub columns: Vec<Column>,
    /// The newest first; empty for a table nobody wrote to.
    pub changes: Vec<Change>,
    /// The state shown now, one of `changes`.
    pub now: Option<i64>,
}

impl Kind {
    fn of(t: &Value) -> Self {
        let Some(name) = t.as_str() else {
            return match t["type"].as_str() {
                Some("list") => Self::Nested("array"),
                Some("map") => Self::Nested("map"),
                _ if Self::of_files(t) => Self::File,
                _ => Self::Nested("row"),
            };
        };
        let plain = match name {
            "string" => return Self::Text,
            "binary" => return Self::Bytes,
            _ if name.starts_with("fixed[") => return Self::Bytes,
            "int" => "integer",
            "long" => "bigint",
            "float" => "real",
            "time" => "time(6)",
            "timestamp" => "timestamp(6)",
            "timestamptz" => "timestamp(6) with time zone",
            same => same,
        };
        Self::Plain(plain.to_string())
    }

    fn of_files(record: &Value) -> bool {
        let fields = record["fields"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let text = |f: &Value| {
            let name = f["name"].as_str().map(str::to_string);
            if f["type"] == "string" {
                name
            } else {
                None
            }
        };
        let names = fields.iter().map(text);
        names
            .collect::<Option<Vec<_>>>()
            .is_some_and(|n| are_files(&n))
    }
}

impl Described {
    fn read(answer: &Value) -> Result<Self> {
        let all = &answer["metadata"];
        let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
        let schema = list(&all["schemas"])
            .into_iter()
            .find(|s| s["schema-id"] == all["current-schema-id"])
            .context("a table without its columns")?;
        let text = |v: &Value| v.as_str().filter(|t| !t.is_empty()).map(str::to_string);
        let columns = list(&schema["fields"]).into_iter().map(|f| {
            Ok(Column {
                name: text(&f["name"]).context("a column without a name")?,
                kind: Kind::of(&f["type"]),
                comment: text(&f["doc"]),
                required: f["required"].as_bool().unwrap_or(false),
            })
        });
        let columns = columns.collect::<Result<_>>()?;
        let changes = list(&all["snapshots"]).into_iter().map(|s| {
            let said = &s["summary"];
            let number = |name: &str| said[name].as_str().and_then(|n| n.parse().ok());
            Ok(Change {
                id: s["snapshot-id"]
                    .as_i64()
                    .context("a change without a number")?,
                made_ms: s["timestamp-ms"].as_i64().unwrap_or(0),
                // The first state has no parent. Trino writes it as an
                // `append`, also for a table made without rows.
                what: match s["parent-snapshot-id"].is_null() {
                    true => "create".to_string(),
                    false => text(&said["operation"]).unwrap_or_default(),
                },
                added_rows: number("added-records"),
                removed_rows: number("deleted-records"),
                rows: number("total-records"),
            })
        });
        let mut changes: Vec<Change> = changes.collect::<Result<_>>()?;
        changes.sort_by_key(|c| std::cmp::Reverse(c.made_ms));
        Ok(Self {
            comment: text(&all["properties"]["comment"]),
            columns,
            now: all["current-snapshot-id"].as_i64().filter(|id| *id > 0),
            changes,
        })
    }
}

impl Catalog {
    pub fn new(door: Door, issuer: Arc<Issuer>) -> Self {
        Self { door, issuer }
    }

    /// Makes the place of the tables, or gives the one there the present key.
    /// Returns its id.
    pub async fn set_up(&self, place: &Place<'_>) -> Result<String> {
        #[derive(Deserialize)]
        struct Info {
            bootstrapped: bool,
        }
        let info: Info = self.ask(Method::GET, "/management/v1/info", None).await?;
        if !info.bootstrapped {
            // Lakekeeper is under Apache 2.0; its first call wants this said.
            let first = json!({ "accept-terms-of-use": true, "is-operator": true });
            self.tell(Method::POST, "/management/v1/bootstrap", Some(first))
                .await?;
        }
        let profile = json!({
            "type": "s3",
            "bucket": place.bucket,
            "key-prefix": FOLDER,
            "region": place.region,
            "endpoint": "http://tentaflow:9000",
            "flavor": "s3-compat",
            "path-style-access": true,
            "sts-enabled": false,
            "remote-signing-enabled": false,
            // The names stay readable in the store: a list of tables that is
            // lost can be made again from the files.
            "storage-layout": {
                "type": "full-hierarchy",
                "namespace": "{name}-{uuid}",
                "tabular": "{name}-{uuid}",
            },
        });
        let credential = json!({
            "type": "s3",
            "credential-type": "access-key",
            "access-key-id": place.key.id,
            "secret-access-key": place.key.secret,
        });
        if let Some(id) = self.warehouse().await? {
            let path = format!("/management/v1/warehouse/{id}/storage");
            let now = json!({ "storage-profile": profile, "storage-credential": credential });
            self.tell(Method::POST, &path, Some(now)).await?;
            return Ok(id);
        }
        let new = json!({
            "warehouse-name": CATALOG,
            "storage-profile": profile,
            "storage-credential": credential,
            "delete-profile": { "type": "soft", "expiration-seconds": DROPPED_KEPT_SECS },
        });
        self.tell(Method::POST, "/management/v1/warehouse", Some(new))
            .await?;
        self.warehouse()
            .await?
            .context("the place of the tables is not there after it was made")
    }

    async fn warehouse(&self) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct List {
            warehouses: Vec<One>,
        }
        #[derive(Deserialize)]
        struct One {
            id: String,
            name: String,
        }
        let list: List = self
            .ask(Method::GET, "/management/v1/warehouse", None)
            .await?;
        let ours = list.warehouses.into_iter().find(|w| w.name == CATALOG);
        Ok(ours.map(|w| w.id))
    }

    async fn place(&self) -> Result<String> {
        self.warehouse().await?.context("no place of the tables")
    }

    /// The schemas; none before the place of the tables is made.
    pub async fn schemas(&self) -> Result<Vec<String>> {
        let Some(id) = self.warehouse().await? else {
            return Ok(Vec::new());
        };
        let all = self.pages(&schemas_of(&id), "namespaces").await?;
        let name = |schema: Value| {
            let name = schema[0].as_str().context("a schema without a name")?;
            Ok(name.to_string())
        };
        all.into_iter().map(name).collect()
    }

    pub async fn add_schema(&self, name: &str) -> Result<()> {
        let schemas = schemas_of(&self.place().await?);
        let new = json!({ "namespace": [name] });
        self.tell(Method::POST, &schemas, Some(new)).await
    }

    /// Removes a schema without tables.
    pub async fn remove_schema(&self, name: &str) -> Result<()> {
        let one = schema_at(&self.place().await?, name);
        self.tell(Method::DELETE, &one, None).await
    }

    /// The names of the tables in `schema`.
    pub async fn names(&self, schema: &str) -> Result<Vec<String>> {
        let base = format!("{}/tables", schema_at(&self.place().await?, schema));
        let all = self.pages(&base, "identifiers").await?;
        let name = |table: Value| {
            let name = table["name"].as_str().context("a table without a name")?;
            Ok(name.to_string())
        };
        all.into_iter().map(name).collect()
    }

    /// One table: its columns and its changes.
    pub async fn describe(&self, schema: &str, table: &str) -> Result<Described> {
        let schema = schema_at(&self.place().await?, schema);
        let path = format!(
            "{schema}/tables/{}?snapshots=all",
            urlencoding::encode(table)
        );
        Described::read(&self.ask(Method::GET, &path, None).await?)
    }

    /// Every table with its present state.
    pub async fn tables(&self) -> Result<Vec<Table>> {
        let mut tables = Vec::new();
        for schema in self.schemas().await? {
            let base = format!("{}/tables", schema_at(&self.place().await?, &schema));
            for name in self.names(&schema).await? {
                let path = format!("{base}/{}?snapshots=refs", urlencoding::encode(&name));
                // A table whose files are gone does not load; the list
                // still has its place, with no state.
                let state = match self.ask::<Value>(Method::GET, &path, None).await {
                    Ok(t) => t["metadata-location"].as_str().unwrap_or("").to_string(),
                    Err(e) => {
                        tracing::warn!("tables: {schema}.{name} does not load: {e:#}");
                        String::new()
                    }
                };
                tables.push(Table {
                    schema: schema.clone(),
                    name,
                    state,
                });
            }
        }
        Ok(tables)
    }

    pub async fn dropped(&self) -> Result<Vec<Dropped>> {
        let Some(id) = self.warehouse().await? else {
            return Ok(Vec::new());
        };
        let base = format!("/management/v1/warehouse/{id}/deleted-tabulars");
        let all = self.pages(&base, "tabulars").await?;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let one = |t: &Value| Dropped {
            id: text(&t["id"]),
            schema: text(&t["namespace"][0]),
            name: text(&t["name"]),
            at: text(&t["deleted-at"]),
        };
        Ok(all.iter().map(one).collect())
    }

    /// It answers, and so does its database.
    pub async fn healthy(&self) -> Result<()> {
        self.exchange(Method::GET, "/health", None)
            .await
            .map(|_| ())
    }

    /// Everything of a list that comes in pages.
    async fn pages(&self, base: &str, field: &str) -> Result<Vec<Value>> {
        let mut all = Vec::new();
        let mut token = String::new();
        loop {
            let path = format!(
                "{base}?pageSize=500&pageToken={}",
                urlencoding::encode(&token)
            );
            let mut page: Value = self.ask(Method::GET, &path, None).await?;
            let next = page["next-page-token"].as_str().map(str::to_string);
            match page[field].take() {
                Value::Array(items) if !items.is_empty() => all.extend(items),
                _ => return Ok(all),
            }
            match next.filter(|t| !t.is_empty() && *t != token) {
                Some(t) => token = t,
                None => return Ok(all),
            }
        }
    }

    /// Makes `table` show the state in `state`, a file of its own in the
    /// store. The table appears when the list does not have it.
    pub async fn point(&self, table: &Table) -> Result<()> {
        let one = schema_at(&self.place().await?, &table.schema);
        if self.ask::<Value>(Method::GET, &one, None).await.is_err() {
            self.add_schema(&table.schema).await?;
        }
        let body = json!({
            "name": table.name,
            "metadata-location": table.state,
            "overwrite": true,
        });
        self.tell(Method::POST, &format!("{one}/register"), Some(body))
            .await
    }

    async fn ask<T: serde::de::DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T> {
        let bytes = self.exchange(method, path, body).await?;
        serde_json::from_slice(&bytes).with_context(|| format!("answer of the catalog to {path}"))
    }

    async fn tell(&self, method: Method, path: &str, body: Option<Value>) -> Result<()> {
        self.exchange(method, path, body).await.map(|_| ())
    }

    async fn exchange(&self, method: Method, path: &str, body: Option<Value>) -> Result<Bytes> {
        let token = self.issuer.token(OURSELVES, FOR_CATALOG)?;
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, format!("{NAME}:{PORT}"))
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(body)))?;
        wire::send_ok(self.door.dial(NAME, PORT).await?, req, MAX_ANSWER).await
    }
}

fn schemas_of(place: &str) -> String {
    format!("/catalog/v1/{place}/namespaces")
}

fn schema_at(place: &str, name: &str) -> String {
    format!("{}/{}", schemas_of(place), urlencoding::encode(name))
}

/// Key of the store behind `s3://<bucket>/<key>`.
pub fn key_of<'a>(location: &'a str, bucket: &str) -> Result<&'a str> {
    let rest = location.strip_prefix("s3://");
    let split = rest.and_then(|r| r.split_once('/'));
    match split.filter(|(b, key)| *b == bucket && !key.is_empty()) {
        Some((_, key)) => Ok(key),
        None => bail!("{location} is not in {bucket}"),
    }
}

/// What the catalog needs to know from its environment.
pub fn environment(database_password: &str, seal: &str) -> String {
    let database = format!("postgresql://tables:{database_password}@database:5432/tables");
    format!(
        "LAKEKEEPER__PG_DATABASE_URL_READ={database}\n\
         LAKEKEEPER__PG_DATABASE_URL_WRITE={database}\n\
         LAKEKEEPER__PG_ENCRYPTION_KEY={seal}\n\
         LAKEKEEPER__BASE_URI=http://{NAME}:{PORT}\n\
         LAKEKEEPER__OPENID_PROVIDER_URI={ISSUER}\n\
         LAKEKEEPER__OPENID_AUDIENCE={FOR_CATALOG}\n\
         LAKEKEEPER__AUTHZ_BACKEND=allowall\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_is_described_by_its_last_shape_and_every_change() {
        let answer = json!({ "metadata": {
            "current-schema-id": 1,
            "schemas": [
                { "schema-id": 0, "fields": [{ "id": 1, "name": "stara", "required": true, "type": "int" }] },
                { "schema-id": 1, "fields": [
                    { "id": 1, "name": "pacjent", "required": true, "type": "string", "doc": "numer" },
                    { "id": 2, "name": "data", "required": false, "type": "date" },
                    { "id": 3, "name": "dawka", "required": false, "type": "decimal(10, 2)" },
                    { "id": 4, "name": "ile", "required": false, "type": "long" },
                    { "id": 5, "name": "fale", "required": false,
                      "type": { "type": "list", "element-id": 6, "element": "double", "element-required": false } },
                ] },
            ],
            "current-snapshot-id": 8,
            "snapshots": [
                { "snapshot-id": 7, "timestamp-ms": 1000,
                  "summary": { "operation": "append", "added-records": "3", "total-records": "3" } },
                { "snapshot-id": 8, "timestamp-ms": 2000,
                  "summary": { "operation": "delete", "deleted-records": "1", "total-records": "2" } },
            ],
            "properties": { "comment": "badania obrazowe" },
        } });
        let told = Described::read(&answer).unwrap();
        assert_eq!(told.comment.as_deref(), Some("badania obrazowe"));
        let kinds: Vec<&Kind> = told.columns.iter().map(|c| &c.kind).collect();
        let plain = |name: &str| Kind::Plain(name.to_string());
        assert_eq!(
            kinds,
            [
                &Kind::Text,
                &plain("date"),
                &plain("decimal(10, 2)"),
                &plain("bigint"),
                &Kind::Nested("array"),
            ]
        );
        assert_eq!(told.now, Some(8));
        let changes: Vec<_> = told.changes.iter().map(|c| (c.id, c.rows)).collect();
        assert_eq!(changes, [(8, Some(2)), (7, Some(3))], "the newest first");
        assert_eq!(told.changes[0].removed_rows, Some(1));
    }

    fn with_snapshots(snapshots: Value) -> Described {
        let answer = json!({ "metadata": {
            "current-schema-id": 0,
            "schemas": [{ "schema-id": 0, "fields": [
                { "id": 1, "name": "pacjent", "required": false, "type": "string" },
            ] }],
            "snapshots": snapshots,
        } });
        Described::read(&answer).unwrap()
    }

    /// The first state of a table is its making, also when rows came with it;
    /// a state whose parent is gone with old states is what it says it is.
    #[test]
    fn the_first_state_of_a_table_is_its_making() {
        let told = with_snapshots(json!([
            { "snapshot-id": 1, "timestamp-ms": 1000,
              "summary": { "operation": "append", "total-records": "0" } },
            { "snapshot-id": 2, "parent-snapshot-id": 1, "timestamp-ms": 2000,
              "summary": { "operation": "append", "added-records": "5", "total-records": "5" } },
        ]));
        let whats: Vec<&str> = told.changes.iter().map(|c| c.what.as_str()).collect();
        assert_eq!(whats, ["append", "create"], "the newest first");

        let told = with_snapshots(json!([
            { "snapshot-id": 9, "parent-snapshot-id": 8, "timestamp-ms": 9000,
              "summary": { "operation": "overwrite", "total-records": "4" } },
        ]));
        assert_eq!(told.changes[0].what, "overwrite");
    }

    /// A record of exactly the fields of a file, each a text, is a column of
    /// files whatever their order; any other record is a record.
    #[test]
    fn a_column_of_files_is_known_by_its_fields() {
        let field = |id: u32, name: &str, kind: &str| {
            let mut field = json!({ "id": id, "required": false });
            field["name"] = json!(name);
            field["type"] = json!(kind);
            field
        };
        let record = |fields: Vec<Value>| json!({ "type": "struct", "fields": fields });
        let file = record(vec![
            field(11, "key", "string"),
            field(12, "store", "string"),
            field(13, "bucket", "string"),
            field(14, "sha256", "string"),
            field(15, "version", "string"),
        ]);
        assert_eq!(Kind::of(&file), Kind::File);

        let mut without = file.clone();
        without["fields"].as_array_mut().unwrap().pop();
        let mut more = file.clone();
        more["fields"]
            .as_array_mut()
            .unwrap()
            .push(field(16, "opis", "string"));
        let mut number = file.clone();
        number["fields"][0]["type"] = json!("long");
        let mut renamed = file.clone();
        renamed["fields"][0]["name"] = json!("klucz");
        for other in [without, more, number, renamed] {
            assert_eq!(Kind::of(&other), Kind::Nested("row"), "{other}");
        }
    }

    #[test]
    fn a_column_of_an_answer_holds_files_by_its_type() {
        for files in [
            "row(store varchar, bucket varchar, key varchar, version varchar, sha256 varchar)",
            r#"row("sha256" varchar, "key" varchar, "store" varchar, "bucket" varchar, "version" varchar)"#,
        ] {
            assert!(holds_files(files), "{files}");
        }
        for other in [
            "varchar",
            "row(store varchar, bucket varchar, key varchar, version varchar)",
            "row(store varchar, bucket varchar, key varchar, version varchar, sha256 bigint)",
            "row(store varchar, bucket varchar, key varchar, version varchar, sha256 varchar(64))",
            "array(row(store varchar, bucket varchar, key varchar, version varchar, sha256 varchar))",
        ] {
            assert!(!holds_files(other), "{other}");
        }
    }

    #[test]
    fn a_dropped_table_is_kept_a_week_from_when_it_was_dropped() {
        let dropped = |at: &str| Dropped {
            id: "1".into(),
            schema: "kardiologia".into(),
            name: "ekg".into(),
            at: at.into(),
        };
        let week_ms = 7 * 24 * 3600 * 1000;
        let at = dropped("2026-12-24T13:47:02.035787Z");
        assert_eq!(at.kept_until_ms(), Some(1_798_120_022_035 + week_ms));
        assert_eq!(dropped("wczoraj").kept_until_ms(), None);
    }
}
