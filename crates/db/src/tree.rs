//! The names in a database, read when a branch is opened. The texts are ours; a name goes in as a value.

use crate::fail::Fail;
use crate::pg::{Client, Limits};
use crate::rows::Row;

/// Names of one branch.
pub const MOST: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Branch {
    Schemas,
    /// Tables, views and the like of a schema whose name holds `find` (empty: all).
    Relations {
        schema: String,
        find: String,
    },
    Columns {
        schema: String,
        relation: String,
    },
    Indexes {
        schema: String,
        relation: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Table,
    Partitioned,
    View,
    Materialized,
    Foreign,
}

/// A name in the tree: shown through [`crate::text::shown`].
#[derive(Clone, PartialEq, Eq)]
pub enum Leaf {
    /// `system`: the server's own.
    Schema {
        name: String,
        system: bool,
    },
    /// `rows`: the server's estimate, if it has one.
    Relation {
        name: String,
        kind: Relation,
        rows: Option<u64>,
    },
    Column {
        name: String,
        kind: String,
        required: bool,
        key: bool,
    },
    Index {
        name: String,
        is: String,
    },
}

pub struct Leaves {
    pub leaves: Vec<Leaf>,
    /// There are more than [`MOST`].
    pub more: bool,
}

const SCHEMAS: &str = "SELECT nspname, nspname LIKE 'pg\\_%' OR nspname = 'information_schema' FROM pg_namespace \
     WHERE nspname NOT LIKE 'pg\\_toast%' AND nspname NOT LIKE 'pg\\_temp%' AND has_schema_privilege(oid, 'USAGE') \
     ORDER BY 2, 1 LIMIT 10001";

const RELATIONS: &str = "SELECT c.relname, c.relkind, c.reltuples::bigint FROM pg_class c \
     JOIN pg_namespace n ON n.oid = c.relnamespace \
     WHERE n.nspname = $1::text::name AND c.relkind IN ('r', 'p', 'v', 'm', 'f') \
     AND ($2::text = '' OR position(lower($2::text) IN lower(c.relname::text)) > 0) \
     ORDER BY 1 LIMIT 10001";

const COLUMNS: &str = "SELECT a.attname, format_type(a.atttypid, a.atttypmod), a.attnotnull, \
     EXISTS (SELECT 1 FROM pg_index i WHERE i.indrelid = c.oid AND i.indisprimary AND a.attnum = ANY (i.indkey::int2[])) \
     FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
     WHERE n.nspname = $1::text::name AND c.relname = $2::text::name AND a.attnum > 0 AND NOT a.attisdropped \
     ORDER BY a.attnum LIMIT 10001";

const INDEXES: &str = "SELECT x.relname, pg_get_indexdef(i.indexrelid) FROM pg_index i \
     JOIN pg_class x ON x.oid = i.indexrelid JOIN pg_class c ON c.oid = i.indrelid \
     JOIN pg_namespace n ON n.oid = c.relnamespace \
     WHERE n.nspname = $1::text::name AND c.relname = $2::text::name ORDER BY 1 LIMIT 10001";

pub async fn read(c: &mut Client, b: &Branch, limits: &Limits) -> Result<Leaves, Fail> {
    let (sql, with): (&str, Vec<&str>) = match b {
        Branch::Schemas => (SCHEMAS, vec![]),
        Branch::Relations { schema, find } => (RELATIONS, vec![schema, find]),
        Branch::Columns { schema, relation } => (COLUMNS, vec![schema, relation]),
        Branch::Indexes { schema, relation } => (INDEXES, vec![schema, relation]),
    };
    let mut rows = c.ask(sql, &with, limits, MOST + 1).await?;
    let more = rows.len() > MOST;
    rows.truncate(MOST);
    let leaves = rows.iter().filter_map(|r| leaf(b, r)).collect();
    Ok(Leaves { leaves, more })
}

fn leaf(b: &Branch, r: &Row) -> Option<Leaf> {
    let text = |i: usize| (r.get(i)?.as_ref()).map(|c| c.text.to_string());
    let yes = |i: usize| text(i).as_deref() == Some("t");
    let name = text(0)?;
    Some(match b {
        Branch::Schemas => Leaf::Schema {
            name,
            system: yes(1),
        },
        Branch::Relations { .. } => Leaf::Relation {
            name,
            kind: match text(1)?.as_str() {
                "r" => Relation::Table,
                "p" => Relation::Partitioned,
                "v" => Relation::View,
                "m" => Relation::Materialized,
                "f" => Relation::Foreign,
                _ => return None,
            },
            // -1, or 0 before version 14: never counted.
            rows: text(2)?.parse().ok().filter(|n| *n > 0),
        },
        Branch::Columns { .. } => Leaf::Column {
            name,
            kind: text(1)?,
            required: yes(2),
            key: yes(3),
        },
        Branch::Indexes { .. } => Leaf::Index { name, is: text(1)? },
    })
}

/// A name as it must stand in a statement: always in quotes, a quote doubled. `None` for a name that can't exist.
pub fn quoted(name: &str) -> Option<String> {
    (!name.is_empty() && !name.contains('\0')).then(|| format!("\"{}\"", name.replace('"', "\"\"")))
}

/// The statement behind "show rows": put into the query field, never run by itself.
pub fn look(schema: &str, relation: &str) -> Option<String> {
    Some(format!(
        "SELECT * FROM {}.{}",
        quoted(schema)?,
        quoted(relation)?
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads a quoted name back in the way PostgreSQL's scanner does.
    fn read_back(s: &str) -> Option<(String, &str)> {
        let mut out = String::new();
        let mut rest = s.strip_prefix('"')?;
        loop {
            let i = rest.find('"')?;
            out.push_str(&rest[..i]);
            rest = &rest[i + 1..];
            match rest.strip_prefix('"') {
                Some(r) => {
                    out.push('"');
                    rest = r;
                }
                None => return Some((out, rest)),
            }
        }
    }

    #[test]
    fn no_name_gets_out_of_its_quotes() {
        for a in 1u8..=255 {
            for b in ['"', '\\', '\'', '$', ';', '\n', 'a'] {
                let name = format!("{b}{}{b}\"{}", a as char, a as char);
                let q = quoted(&name).unwrap();
                assert_eq!(read_back(&q), Some((name.clone(), "")), "{q}");
                let l = look(&name, &name).unwrap();
                let (first, rest) = read_back(l.strip_prefix("SELECT * FROM ").unwrap()).unwrap();
                assert_eq!(first, name);
                assert_eq!(read_back(rest.strip_prefix('.').unwrap()), Some((name, "")));
            }
        }
        assert_eq!(quoted("a\0b"), None);
        assert_eq!(quoted(""), None);
    }

    #[test]
    fn names_go_in_as_values_only() {
        for s in [SCHEMAS, RELATIONS, COLUMNS, INDEXES] {
            assert!(!s.contains('{') && s.ends_with("LIMIT 10001"));
        }
    }
}
