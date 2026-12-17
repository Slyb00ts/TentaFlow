// =============================================================================
// File: protocol/sql.rs - wire types of the per-addon SQL host functions
// Purpose: CBOR inputs and outputs of `sql_exec_v1`, `sql_query_v1`,
// `sql_query_one_v1` and `sql_transaction_v1`. The query text travels as raw
// UTF-8 beside the params; params are a CBOR array of `SqlValue`.
// Example:
//   let params = minicbor::to_vec(&[SqlValue::String("n1".into()), SqlValue::I64(7)])?;
//   let reply: SqlQueryOutput = minicbor::decode(&host_reply)?;
// =============================================================================

use minicbor::data::Type;
use minicbor::decode::Error as DecodeError;
use minicbor::{Decode, Decoder, Encode, Encoder};

/// One SQL value: a bound parameter or a result cell.
///
/// Wire: CBOR null, bool, integer (i64 range), float, text or byte string.
/// SQLite has no boolean: a `Bool` parameter binds as INTEGER 0/1 and the host
/// never sends one back. BLOB travels as a byte string, never as base64.
#[derive(Debug, Clone, PartialEq)]
pub enum SqlValue {
    Null,
    Bool(bool),
    I64(i64),
    F64(f64),
    String(String),
    Bytes(Vec<u8>),
}

impl SqlValue {
    pub fn as_i64(&self) -> Option<i64> {
        if let Self::I64(v) = self {
            Some(*v)
        } else {
            None
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        if let Self::String(s) = self {
            Some(s.as_str())
        } else {
            None
        }
    }
}

impl<C> Encode<C> for SqlValue {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        _ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        match self {
            Self::Null => e.null()?,
            Self::Bool(b) => e.bool(*b)?,
            Self::I64(n) => e.i64(*n)?,
            Self::F64(f) => e.f64(*f)?,
            Self::String(s) => e.str(s)?,
            Self::Bytes(b) => e.bytes(b)?,
        };
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for SqlValue {
    fn decode(d: &mut Decoder<'b>, _ctx: &mut C) -> Result<Self, DecodeError> {
        match d.datatype()? {
            Type::Null => {
                d.null()?;
                Ok(Self::Null)
            }
            Type::Bool => Ok(Self::Bool(d.bool()?)),
            Type::U8 | Type::U16 | Type::U32 | Type::U64 => i64::try_from(d.u64()?)
                .map(Self::I64)
                .map_err(|_| DecodeError::message("SQL integer beyond i64")),
            Type::I8 | Type::I16 | Type::I32 | Type::I64 => Ok(Self::I64(d.i64()?)),
            Type::F16 | Type::F32 | Type::F64 => Ok(Self::F64(d.f64()?)),
            Type::String => Ok(Self::String(String::from(d.str()?))),
            Type::Bytes => Ok(Self::Bytes(d.bytes()?.to_vec())),
            _ => Err(DecodeError::message("unsupported SQL value type")),
        }
    }
}

/// Reads a definite-length array of `T`. The capacity is bounded by the bytes
/// left, since every item takes at least one, so a forged length cannot make
/// the reader allocate more than the input could hold.
fn decode_array<'b, C, T: Decode<'b, C>>(
    d: &mut Decoder<'b>,
    ctx: &mut C,
) -> Result<Vec<T>, DecodeError> {
    let len = d
        .array()?
        .ok_or_else(|| DecodeError::message("indefinite-length array"))?;
    let left = d.input().len().saturating_sub(d.position()) as u64;
    let mut out = Vec::with_capacity(len.min(left) as usize);
    for _ in 0..len {
        out.push(T::decode(d, ctx)?);
    }
    Ok(out)
}

fn map_len(d: &mut Decoder<'_>) -> Result<u64, DecodeError> {
    d.map()?
        .ok_or_else(|| DecodeError::message("indefinite-length map"))
}

/// Output of `sql_exec_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct SqlExecOutput {
    #[n(0)]
    pub rows_affected: u64,
    #[n(1)]
    pub last_insert_id: i64,
}

/// Output of `sql_query_v1`: column names and every row, cells in column
/// order. Rows are read by hand so a large reply allocates each row once.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SqlQueryOutput {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<SqlValue>>,
}

impl<C> Encode<C> for SqlQueryOutput {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        e.map(2)?;
        e.u8(0)?.array(self.columns.len() as u64)?;
        for c in &self.columns {
            e.str(c)?;
        }
        e.u8(1)?.array(self.rows.len() as u64)?;
        for row in &self.rows {
            e.array(row.len() as u64)?;
            for cell in row {
                cell.encode(e, ctx)?;
            }
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for SqlQueryOutput {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut out = Self::default();
        for _ in 0..map_len(d)? {
            match d.u64()? {
                0 => out.columns = decode_array(d, ctx)?,
                1 => {
                    let len = d
                        .array()?
                        .ok_or_else(|| DecodeError::message("indefinite-length array"))?;
                    let left = d.input().len().saturating_sub(d.position()) as u64;
                    out.rows = Vec::with_capacity(len.min(left) as usize);
                    for _ in 0..len {
                        out.rows.push(decode_array(d, ctx)?);
                    }
                }
                _ => d.skip()?,
            }
        }
        Ok(out)
    }
}

/// Output of `sql_query_one_v1`: the first row, or no key when the query
/// returned nothing.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SqlQueryOneOutput {
    pub row: Option<Vec<SqlValue>>,
}

impl<C> Encode<C> for SqlQueryOneOutput {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        match &self.row {
            None => {
                e.map(0)?;
            }
            Some(row) => {
                e.map(1)?.u8(0)?.array(row.len() as u64)?;
                for cell in row {
                    cell.encode(e, ctx)?;
                }
            }
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for SqlQueryOneOutput {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut out = Self::default();
        for _ in 0..map_len(d)? {
            match d.u64()? {
                0 if d.datatype()? == Type::Null => d.null()?,
                0 => out.row = Some(decode_array(d, ctx)?),
                _ => d.skip()?,
            }
        }
        Ok(out)
    }
}

/// One statement of `sql_transaction_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct SqlStatement {
    #[n(0)]
    pub query: String,
    #[n(1)]
    pub params: Vec<SqlValue>,
}

/// Input of `sql_transaction_v1`: statements run atomically, in order.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct SqlTransactionInput {
    #[n(0)]
    pub statements: Vec<SqlStatement>,
}

/// Output of `sql_transaction_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct SqlTransactionOutput {
    #[n(0)]
    pub rows_affected_total: u64,
}

/// Decodes the params of `sql_exec_v1` / `sql_query_v1` / `sql_query_one_v1`.
/// An empty input means no params.
pub fn decode_params(bytes: &[u8]) -> Result<Vec<SqlValue>, DecodeError> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let mut d = Decoder::new(bytes);
    let params = decode_array(&mut d, &mut ())?;
    if d.position() != bytes.len() {
        return Err(DecodeError::message("trailing bytes after SQL params"));
    }
    Ok(params)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn checked<T: Encode<()>>(value: &T) -> String {
        let bytes = minicbor::to_vec(value).expect("encode");
        crate::validate_canonical(&bytes).expect("canonical");
        hex(&bytes)
    }

    fn all_kinds() -> Vec<SqlValue> {
        vec![
            SqlValue::Null,
            SqlValue::Bool(true),
            SqlValue::I64(-300),
            SqlValue::I64(i64::MAX),
            SqlValue::F64(1.5),
            SqlValue::String("Łoś".into()),
            SqlValue::Bytes(vec![0xde, 0xad]),
        ]
    }

    // Same lines as `sql_*` in
    // tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt.
    const PARAMS: &str = "87f6f539012b1b7ffffffffffffffffb3ff800000000000065c5816fc59b42dead";
    const TRANSACTION_INPUT: &str =
        "a10082a2006b44454c4554452046524f4d0180a200781f55504441544520742053455420613d3f2c20623d3f20574845524520633d3f0187f6f539012b1b7ffffffffffffffffb3ff800000000000065c5816fc59b42dead";
    const QUERY_OUTPUT: &str =
        "a200826269646474616773018287f6f539012b1b7ffffffffffffffffb3ff800000000000065c5816fc59b42dead80";
    const QUERY_ONE_OUTPUT: &str = "a1008201f6";
    const QUERY_ONE_EMPTY: &str = "a0";
    const EXEC_OUTPUT: &str = "a200020139ffff";
    const TRANSACTION_OUTPUT: &str = "a1000c";

    /// The wire contract of the four SQL host functions, shared with the C#
    /// SDK through the golden vectors. Every value kind round-trips.
    #[test]
    fn sql_wire_matches_the_dotnet_golden() {
        let params = all_kinds();
        assert_eq!(checked(&params), PARAMS);
        assert_eq!(
            decode_params(&minicbor::to_vec(&params).unwrap()).unwrap(),
            params
        );
        assert!(decode_params(&[]).unwrap().is_empty());

        let tx = SqlTransactionInput {
            statements: vec![
                SqlStatement {
                    query: "DELETE FROM".into(),
                    params: vec![],
                },
                SqlStatement {
                    query: "UPDATE t SET a=?, b=? WHERE c=?".into(),
                    params: params.clone(),
                },
            ],
        };
        assert_eq!(checked(&tx), TRANSACTION_INPUT);

        let query = SqlQueryOutput {
            columns: vec!["id".into(), "tags".into()],
            rows: vec![params.clone(), vec![]],
        };
        assert_eq!(checked(&query), QUERY_OUTPUT);
        let decoded: SqlQueryOutput = minicbor::decode(&minicbor::to_vec(&query).unwrap()).unwrap();
        assert_eq!(decoded, query);

        let one = SqlQueryOneOutput {
            row: Some(vec![SqlValue::I64(1), SqlValue::Null]),
        };
        assert_eq!(checked(&one), QUERY_ONE_OUTPUT);
        assert_eq!(checked(&SqlQueryOneOutput { row: None }), QUERY_ONE_EMPTY);
        let none: SqlQueryOneOutput = minicbor::decode(&[0xa1, 0x00, 0xf6]).unwrap();
        assert_eq!(none.row, None);

        assert_eq!(
            checked(&SqlExecOutput {
                rows_affected: 2,
                last_insert_id: -65536,
            }),
            EXEC_OUTPUT
        );
        assert_eq!(
            checked(&SqlTransactionOutput {
                rows_affected_total: 12,
            }),
            TRANSACTION_OUTPUT
        );

        // An integer beyond i64 is refused, never rounded into a float.
        assert!(
            decode_params(&[0x81, 0x1b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]).is_err()
        );
    }
}
