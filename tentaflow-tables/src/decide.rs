// =============================================================================
// File: decide.rs - may this be done? Trino asks before everything it does.
//
//       Trino has no accounts and no rights of its own. Its OPA plugin sends a
//       question for each operation and object, and TentaFlow answers in the
//       same format, so there is no OPA server. No answer is a refusal there.
//
//       Everything is refused unless it is named here: what a new version of
//       Trino starts asking about is refused until somebody reads it.
// =============================================================================

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::Value;

use crate::issuer::OURSELVES;

/// The catalog of our own tables in Trino.
pub const CATALOG: &str = "dane";
/// Trino's own list of what is there. It leaves out of it what the person may
/// not see: it asks about each schema, table and column.
const LISTED: &str = "information_schema";
/// What a person may say about a new table. The other settings either stand at
/// what they are without a word, or would put its files somewhere else.
const TABLE_SETTINGS: [&str; 6] = [
    "format",
    "format_version",
    "compression_codec",
    "partitioning",
    "sorted_by",
    "max_commit_retry",
];

#[derive(Debug, Deserialize)]
pub struct Question {
    pub input: Input,
}

#[derive(Debug, Deserialize)]
pub struct Input {
    pub context: Context,
    pub action: Action,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    pub identity: Identity,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub user: String,
    /// `run`: the number TentaFlow gave the query.
    #[serde(default)]
    pub extra_credentials: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    pub operation: String,
    #[serde(default)]
    pub resource: Resource,
    /// The new name, for a change of one.
    #[serde(default)]
    pub target_resource: Resource,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Resource {
    pub catalog: Option<Named>,
    pub schema: Option<Place>,
    pub table: Option<Place>,
}

#[derive(Debug, Deserialize)]
pub struct Named {
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub catalog_name: String,
    #[serde(default)]
    pub schema_name: String,
    #[serde(default)]
    pub table_name: String,
    /// Of a new table.
    #[serde(default)]
    pub properties: HashMap<String, Value>,
    /// Those a query reads, or a list keeps out.
    #[serde(default)]
    pub columns: Vec<String>,
}

/// What a person needs to do something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need<'a> {
    /// To know that there is such a schema.
    Schema(&'a str),
    /// To read a table, or its files, history and other sides
    /// (`"table$files"`).
    Read { schema: &'a str, table: &'a str },
    /// To change its rows or its shape.
    Change { schema: &'a str, table: &'a str },
}

impl Place {
    /// The table, also when one of its sides is meant.
    fn whole(&self) -> &str {
        let name = self.table_name.as_str();
        name.split_once('$').map_or(name, |(table, _)| table)
    }

    fn read(&self) -> Need<'_> {
        Need::Read {
            schema: &self.schema_name,
            table: self.whole(),
        }
    }

    fn change(&self) -> Need<'_> {
        Need::Change {
            schema: &self.schema_name,
            table: self.whole(),
        }
    }

    fn stays_in_its_place(&self) -> bool {
        let unsaid = |v: &Value| matches!(v, Value::Null | Value::Bool(false));
        self.properties
            .iter()
            .all(|(name, value)| unsaid(value) || TABLE_SETTINGS.contains(&name.as_str()))
    }
}

impl Action {
    /// What a person needs for it, everything of the list; nothing for what
    /// anybody who may ask at all may do. `None`: nobody may do it by a query.
    pub fn needs(&self) -> Option<Vec<Need<'_>>> {
        let operation = self.operation.as_str();
        if operation == "ExecuteQuery" {
            return Some(Vec::new());
        }
        if self.resource.catalog() != Some(CATALOG) {
            return None;
        }
        let schema = self.resource.schema.as_ref();
        let table = self.resource.table.as_ref();
        let listed = |p: &Place| p.schema_name == LISTED;
        let one = |need| Some(vec![need]);
        match (operation, schema, table) {
            ("AccessCatalog" | "FilterCatalogs" | "ShowSchemas", None, None) => Some(Vec::new()),
            ("FilterSchemas" | "ShowTables", Some(s), None) if listed(s) => Some(Vec::new()),
            ("FilterSchemas" | "ShowTables", Some(s), None) => one(Need::Schema(&s.schema_name)),
            (
                "FilterTables" | "FilterColumns" | "ShowColumns" | "SelectFromColumns",
                None,
                Some(t),
            ) if listed(t) => Some(Vec::new()),
            (
                "FilterTables" | "FilterColumns" | "ShowColumns" | "ShowCreateTable"
                | "SelectFromColumns",
                None,
                Some(t),
            ) => one(t.read()),
            (
                "InsertIntoTable" | "UpdateTableColumns" | "DeleteFromTable" | "TruncateTable"
                | "DropTable" | "SetTableComment" | "SetColumnComment" | "AddColumn" | "DropColumn"
                | "RenameColumn" | "AlterColumn",
                None,
                Some(t),
            ) => one(t.change()),
            ("CreateTable", None, Some(t)) if t.stays_in_its_place() => one(t.change()),
            ("RenameTable", None, Some(t)) => {
                let to = self.target_resource.table.as_ref()?;
                (to.catalog_name == CATALOG).then(|| vec![t.change(), to.change()])
            }
            _ => None,
        }
    }

    /// It only keeps out of a list what the person may not see; a "no"
    /// refuses nothing.
    pub fn filters(&self) -> bool {
        self.operation.starts_with("Filter")
    }

    /// It reads or changes rows, and does not only look what there is.
    pub fn touches(&self) -> bool {
        let looks = ["Filter", "Show"];
        !looks.iter().any(|w| self.operation.starts_with(w))
    }
}

impl Resource {
    /// The catalog the operation is about, whatever kind of object it names.
    fn catalog(&self) -> Option<&str> {
        let place = self.table.as_ref().or(self.schema.as_ref());
        match (&self.catalog, place) {
            (Some(c), None) => Some(&c.name),
            (None, Some(p)) => Some(&p.catalog_name),
            _ => None,
        }
    }
}

/// Decides for everybody but TentaFlow itself.
pub type Rights = std::sync::Arc<dyn Fn(&Input) -> bool + Send + Sync>;

pub fn allowed(q: &Input, rights: &Rights) -> bool {
    if q.context.identity.user == OURSELVES {
        ours(&q.action)
    } else {
        rights(q)
    }
}

/// TentaFlow's own query only checks that the tables can be listed.
fn ours(a: &Action) -> bool {
    let here = a.resource.catalog() == Some(CATALOG);
    match a.operation.as_str() {
        "ExecuteQuery" => true,
        "AccessCatalog" | "FilterCatalogs" | "ShowSchemas" | "FilterSchemas" => here,
        "SelectFromColumns" => {
            let table = a.resource.table.as_ref();
            here && table.is_some_and(|t| t.schema_name == "information_schema")
        }
        _ => false,
    }
}

/// What a check of TentaFlow's own may do: read these columns of this table,
/// not its other columns, its sides (`"table$files"`) or anything else.
pub fn reads_only(
    a: &Action,
    schema: &str,
    table: &str,
    columns: &std::collections::BTreeSet<String>,
) -> bool {
    let here = a.resource.catalog() == Some(CATALOG);
    let this = |t: &&Place| t.schema_name == schema && t.table_name == table;
    let target = a.resource.table.as_ref().filter(this);
    match a.operation.as_str() {
        "ExecuteQuery" => true,
        "AccessCatalog" => here && a.resource.table.is_none() && a.resource.schema.is_none(),
        "FilterColumns" => here && target.is_some(),
        "SelectFromColumns" => {
            here && target.is_some_and(|t| t.columns.iter().all(|c| columns.contains(c)))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asks(user: &str, operation: &str, resource: &str) -> bool {
        let text = format!(
            r#"{{"input":{{"context":{{"identity":{{"user":"{user}","groups":[]}},
                "softwareStack":{{"trinoVersion":"484"}},"properties":{{}}}},
                "action":{{"operation":"{operation}","resource":{resource}}}}}}}"#
        );
        let q: Question = serde_json::from_str(&text).unwrap();
        allowed(
            &q.input,
            &(std::sync::Arc::new(|_: &Input| false) as Rights),
        )
    }

    fn needs(operation: &str, resource: &str, target: &str) -> Option<Vec<String>> {
        let text = format!(
            r#"{{"operation":"{operation}","resource":{resource},"targetResource":{target}}}"#
        );
        let action: Action = serde_json::from_str(&text).unwrap();
        let needs = action.needs()?;
        Some(needs.iter().map(|n| format!("{n:?}")).collect())
    }

    #[test]
    fn a_person_needs_the_right_to_the_table_whatever_side_of_it_they_ask_about() {
        let table = |name: &str, more: &str| {
            format!(
                r#"{{"table":{{"catalogName":"dane","schemaName":"onkologia","tableName":"{name}"{more}}}}}"#
            )
        };
        let read = vec![r#"Read { schema: "onkologia", table: "badania" }"#.to_string()];
        let change = vec![r#"Change { schema: "onkologia", table: "badania" }"#.to_string()];
        for name in ["badania", "badania$files", "badania$partitions"] {
            assert_eq!(
                needs("SelectFromColumns", &table(name, ""), "{}").as_ref(),
                Some(&read)
            );
        }
        let badania = table("badania", "");
        assert_eq!(
            needs("InsertIntoTable", &badania, "{}"),
            Some(change.clone())
        );

        // A new table takes its place from us, never from the query.
        let new = |properties: &str| {
            needs(
                "CreateTable",
                &table("badania", &format!(r#","properties":{{{properties}}}"#)),
                "{}",
            )
        };
        let plain = r#""format":"PARQUET","location":null,"object_store_layout_enabled":false"#;
        assert_eq!(new(plain), Some(change.clone()));
        for elsewhere in [
            r#""location":"s3://inny/koszyk""#,
            r#""data_location":"s3://inny/koszyk""#,
            r#""extra_properties":{"write.data.path":"s3://inny"}"#,
        ] {
            assert_eq!(new(elsewhere), None, "{elsewhere}");
        }

        // A table moved to another schema needs both.
        let there = r#"{"table":{"catalogName":"dane","schemaName":"inne","tableName":"b"}}"#;
        let both = needs("RenameTable", &badania, there).unwrap();
        assert_eq!(both.len(), 2);
        assert!(both[1].contains("inne"));
        assert_eq!(needs("RenameTable", &badania, "{}"), None);
    }

    #[test]
    fn a_query_never_does_what_belongs_to_the_console_or_to_trino_itself() {
        let catalog = r#"{"catalog":{"name":"dane"}}"#;
        let schema = r#"{"schema":{"catalogName":"dane","schemaName":"onkologia"}}"#;
        let table = r#"{"table":{"catalogName":"dane","schemaName":"o","tableName":"b"}}"#;
        let function = r#"{"function":{"catalogSchema":{"catalogName":"dane","schemaName":"system"},"functionName":"table_changes"}}"#;
        for (operation, resource) in [
            ("ImpersonateUser", r#"{"user":{"user":"jan"}}"#),
            (
                "SetSystemSessionProperty",
                r#"{"systemSessionProperty":{"name":"query_max_run_time"}}"#,
            ),
            ("SetCatalogSessionProperty", catalog),
            ("ReadSystemInformation", "{}"),
            ("CreateCatalog", catalog),
            ("CreateSchema", schema),
            ("DropSchema", schema),
            ("CreateView", table),
            ("CreateMaterializedView", table),
            ("CreateFunction", function),
            ("ExecuteFunction", function),
            ("ExecuteProcedure", function),
            ("ExecuteTableProcedure", table),
            ("SetTableProperties", table),
            ("SetTableAuthorization", table),
            ("KillQueryOwnedBy", r#"{"user":{"user":"jan"}}"#),
        ] {
            assert_eq!(needs(operation, resource, "{}"), None, "{operation}");
        }
        let system =
            r#"{"table":{"catalogName":"system","schemaName":"runtime","tableName":"queries"}}"#;
        assert_eq!(needs("SelectFromColumns", system, "{}"), None);
        assert_eq!(
            needs("AccessCatalog", r#"{"catalog":{"name":"system"}}"#, "{}"),
            None
        );
    }

    #[test]
    fn a_check_reads_the_columns_it_was_given_of_one_table_and_nothing_else() {
        let given: std::collections::BTreeSet<String> = ["skan".to_string()].into();
        let asks = |operation: &str, resource: &str| {
            let text = format!(r#"{{"operation":"{operation}","resource":{resource}}}"#);
            let action: Action = serde_json::from_str(&text).unwrap();
            reads_only(&action, "onkologia", "badania", &given)
        };
        let table = |catalog: &str, schema: &str, name: &str, columns: &str| {
            format!(
                r#"{{"table":{{"catalogName":"{catalog}","schemaName":"{schema}","tableName":"{name}","columns":[{columns}]}}}}"#
            )
        };
        let ours = |columns: &str| table("dane", "onkologia", "badania", columns);
        assert!(asks("ExecuteQuery", "{}"));
        assert!(asks("AccessCatalog", r#"{"catalog":{"name":"dane"}}"#));
        assert!(asks("SelectFromColumns", &ours(r#""skan""#)));
        assert!(asks("FilterColumns", &ours(r#""skan","pesel""#)));
        for (operation, resource) in [
            (
                "AccessCatalog",
                r#"{"catalog":{"name":"system"}}"#.to_string(),
            ),
            ("SelectFromColumns", ours(r#""skan","pesel""#)),
            ("SelectFromColumns", ours(r#""pesel""#)),
            (
                "SelectFromColumns",
                table("dane", "onkologia", "badania$files", r#""skan""#),
            ),
            (
                "SelectFromColumns",
                table("dane", "onkologia", "inne", r#""skan""#),
            ),
            (
                "SelectFromColumns",
                table("dane", "kardiologia", "badania", r#""skan""#),
            ),
            (
                "SelectFromColumns",
                table("system", "onkologia", "badania", r#""skan""#),
            ),
            ("InsertIntoTable", ours("")),
            ("DeleteFromTable", ours("")),
            ("ShowSchemas", r#"{"catalog":{"name":"dane"}}"#.to_string()),
            ("ImpersonateUser", r#"{"user":{"user":"jan"}}"#.to_string()),
        ] {
            assert!(!asks(operation, &resource), "{operation} {resource}");
        }
    }

    #[test]
    fn what_is_not_named_is_refused_even_to_ourselves() {
        let ours = r#"{"catalog":{"name":"dane"}}"#;
        let system = r#"{"catalog":{"name":"system"}}"#;
        let table = r#"{"table":{"catalogName":"dane","schemaName":"onkologia","tableName":"badania","columns":["pacjent"]}}"#;
        assert!(asks("tentaflow", "AccessCatalog", ours));
        assert!(!asks("tentaflow", "AccessCatalog", system));
        assert!(!asks("tentaflow", "SelectFromColumns", table));
        for operation in [
            "ImpersonateUser",
            "SetSystemSessionProperty",
            "ExecuteProcedure",
            "ExecuteTableProcedure",
            "CreateView",
            "CreateCatalog",
            "KillQueryOwnedBy",
            "SomethingNew",
        ] {
            assert!(!asks("tentaflow", operation, ours), "{operation}");
        }
        assert!(!asks("somebody", "ExecuteQuery", "{}"));
    }
}
