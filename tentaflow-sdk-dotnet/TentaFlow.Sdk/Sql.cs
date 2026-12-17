// ===== File: Sql.cs - per-addon SQLite through the sql_* host functions =====
// Params and replies are CBOR, the wire types of tentaflow-sdk-spec
// protocol/sql.rs: params = array of values; exec = {0: rows_affected,
// 1: last_insert_id}; query = {0: [column], 1: [[value]]}; query_one =
// {0: [value]} or {} when there is no row; transaction input =
// {0: [{0: query, 1: [value]}]}, output = {0: rows_affected_total}.
// Example:
//   Sql.Exec("INSERT INTO t (name, n) VALUES (?, ?)", "Ala", 7);
//   foreach (var row in Sql.Query("SELECT name FROM t").Rows) { row[0].AsString(); }

#nullable enable

using System;
using System.Collections.Generic;
using TentaFlow.Sdk.Cbor;
using TentaFlow.Sdk.Components;

namespace TentaFlow.Sdk;

/// <summary>
/// One SQL value: a bound parameter or a result cell. Text -> TEXT, Integer
/// -> INTEGER, Real -> REAL, Bool -> INTEGER 0/1, Bytes -> BLOB, Null -> NULL.
/// The host never returns Bool (SQLite has no boolean).
/// </summary>
public sealed class SqlValue : IEquatable<SqlValue>
{
    public enum ValueKind
    {
        Null,
        Bool,
        Integer,
        Real,
        Text,
        Bytes,
    }

    public static readonly SqlValue Null = new(ValueKind.Null);

    public ValueKind Kind { get; }

    private readonly long _i;
    private readonly double _f;
    private readonly string? _s;
    private readonly byte[]? _bytes;

    private SqlValue(ValueKind kind, long i = 0, double f = 0, string? s = null, byte[]? bytes = null)
    {
        Kind = kind;
        _i = i;
        _f = f;
        _s = s;
        _bytes = bytes;
    }

    public static SqlValue Bool(bool v) => new(ValueKind.Bool, i: v ? 1 : 0);

    public static SqlValue Integer(long v) => new(ValueKind.Integer, i: v);

    public static SqlValue Real(double v) => new(ValueKind.Real, f: v);

    public static SqlValue Text(string? v) => v is null ? Null : new(ValueKind.Text, s: v);

    public static SqlValue Bytes(byte[]? v) => v is null ? Null : new(ValueKind.Bytes, bytes: v);

    public static implicit operator SqlValue(long v) => Integer(v);

    public static implicit operator SqlValue(int v) => Integer(v);

    public static implicit operator SqlValue(double v) => Real(v);

    public static implicit operator SqlValue(bool v) => Bool(v);

    public static implicit operator SqlValue(string? v) => Text(v);

    public static implicit operator SqlValue(byte[]? v) => Bytes(v);

    public bool IsNull => Kind == ValueKind.Null;

    /// <summary>INTEGER (or a Bool parameter as 0/1); null otherwise.</summary>
    public long? AsLong() => Kind is ValueKind.Integer or ValueKind.Bool ? _i : null;

    /// <summary>REAL, or an INTEGER widened; null otherwise.</summary>
    public double? AsDouble() => Kind switch
    {
        ValueKind.Real => _f,
        ValueKind.Integer => _i,
        _ => null,
    };

    public string? AsString() => Kind == ValueKind.Text ? _s : null;

    public byte[]? AsBytes() => Kind == ValueKind.Bytes ? _bytes : null;

    internal void Encode(CborWriter w)
    {
        switch (Kind)
        {
            case ValueKind.Null:
                w.WriteNull();
                break;
            case ValueKind.Bool:
                w.WriteBool(_i != 0);
                break;
            case ValueKind.Integer:
                w.WriteInt(_i);
                break;
            case ValueKind.Real:
                w.WriteFloat64(_f);
                break;
            case ValueKind.Text:
                w.WriteText(_s!);
                break;
            case ValueKind.Bytes:
                w.WriteBytes(_bytes!);
                break;
        }
    }

    internal static SqlValue Decode(CborReader r)
    {
        byte ib = r.PeekInitialByte();
        switch (ib >> 5)
        {
            case 0:
            case 1:
                try
                {
                    return Integer(r.ReadInt());
                }
                catch (OverflowException e)
                {
                    throw new FormatException("CBOR: SQL integer beyond i64", e);
                }
            case 2:
                return Bytes(r.ReadBytes());
            case 3:
                return Text(r.ReadText());
        }
        return ib switch
        {
            0xf6 => ReadNull(r),
            0xf4 or 0xf5 => Bool(r.ReadBool()),
            0xf9 or 0xfa or 0xfb => Real(r.ReadFloat()),
            _ => throw new FormatException("CBOR: unsupported SQL value type"),
        };
    }

    private static SqlValue ReadNull(CborReader r)
    {
        r.ReadNull();
        return Null;
    }

    public bool Equals(SqlValue? other)
    {
        if (other is null || other.Kind != Kind)
        {
            return false;
        }
        return Kind switch
        {
            ValueKind.Real => _f.Equals(other._f),
            ValueKind.Text => _s == other._s,
            ValueKind.Bytes => _bytes.AsSpan().SequenceEqual(other._bytes),
            _ => _i == other._i,
        };
    }

    public override bool Equals(object? obj) => Equals(obj as SqlValue);

    public override int GetHashCode() => HashCode.Combine(Kind, _i, _f, _s);

    public override string ToString() => Kind switch
    {
        ValueKind.Null => "NULL",
        ValueKind.Text => _s!,
        ValueKind.Real => _f.ToString(System.Globalization.CultureInfo.InvariantCulture),
        ValueKind.Bytes => $"<{_bytes!.Length} bytes>",
        ValueKind.Bool => _i != 0 ? "true" : "false",
        _ => _i.ToString(System.Globalization.CultureInfo.InvariantCulture),
    };
}

public sealed class SqlExecResult
{
    public ulong RowsAffected { get; init; }
    public long LastInsertId { get; init; }
}

public sealed class SqlQueryResult
{
    public IReadOnlyList<string> Columns { get; init; } = Array.Empty<string>();

    /// <summary>Rows, cells in column order.</summary>
    public IReadOnlyList<SqlValue[]> Rows { get; init; } = Array.Empty<SqlValue[]>();
}

/// <summary>One statement of <see cref="Sql.Transaction"/>.</summary>
public sealed class SqlStatement
{
    public SqlStatement(string query, params SqlValue[] parameters)
    {
        Query = query;
        Parameters = parameters;
    }

    public string Query { get; }
    public SqlValue[] Parameters { get; }
}

public static class Sql
{
    /// <summary>
    /// Runs one DML statement (INSERT/UPDATE/DELETE). Needs the `sql.write`
    /// permission and `[storage] sql = true`.
    /// </summary>
    public static SqlExecResult Exec(string query, params SqlValue[] parameters) =>
        DecodeExec(Call(HostImports.SqlExecV1, "sql_exec_v1", query, parameters));

    /// <summary>Runs a SELECT (or WITH/EXPLAIN) and returns every row. Needs `sql.read`.</summary>
    public static SqlQueryResult Query(string query, params SqlValue[] parameters) =>
        DecodeQuery(Call(HostImports.SqlQueryV1, "sql_query_v1", query, parameters));

    /// <summary>Runs a SELECT and returns its first row, or null. Needs `sql.read`.</summary>
    public static SqlValue[]? QueryOne(string query, params SqlValue[] parameters) =>
        DecodeQueryOne(Call(HostImports.SqlQueryOneV1, "sql_query_one_v1", query, parameters));

    /// <summary>
    /// Runs the statements atomically: all commit or all roll back. Returns the
    /// sum of their affected rows. Needs `sql.write`.
    /// </summary>
    public static ulong Transaction(IReadOnlyList<SqlStatement> statements)
    {
        var result = HostCalls.CallInOut(
            HostImports.SqlTransactionV1, EncodeTransaction(statements));
        if (result.Code != 0)
        {
            throw new HostCallException("sql_transaction_v1", result.Code);
        }
        return DecodeTransaction(result.Data);
    }

    private static unsafe byte[] Call(
        Func<int, int, int, int, int, int, int, int> fn,
        string name, string query, SqlValue[] parameters)
    {
        var p = EncodeParams(parameters);
        fixed (byte* pp = p)
        {
            int paramsPtr = p.Length == 0 ? 0 : (int)pp;
            int paramsLen = p.Length;
            var result = HostCalls.CallInOut(
                (inPtr, inLen, outPtr, outCap, outLenPtr) =>
                    fn(inPtr, inLen, paramsPtr, paramsLen, outPtr, outCap, outLenPtr),
                HostCalls.Utf8(query));
            if (result.Code != 0)
            {
                throw new HostCallException(name, result.Code);
            }
            return result.Data;
        }
    }

    // An empty input means no params.
    internal static byte[] EncodeParams(SqlValue[] parameters)
    {
        if (parameters.Length == 0)
        {
            return Array.Empty<byte>();
        }
        var w = new CborWriter(16 + parameters.Length * 16);
        WriteValues(w, parameters);
        return w.ToArray();
    }

    internal static byte[] EncodeTransaction(IReadOnlyList<SqlStatement> statements)
    {
        var w = new CborWriter(256);
        w.WriteMapHeader(1);
        w.WriteUInt(0);
        w.WriteArrayHeader(statements.Count);
        foreach (var s in statements)
        {
            w.WriteMapHeader(2);
            w.WriteUInt(0);
            w.WriteText(s.Query);
            w.WriteUInt(1);
            WriteValues(w, s.Parameters);
        }
        return w.ToArray();
    }

    private static void WriteValues(CborWriter w, SqlValue[] values)
    {
        w.WriteArrayHeader(values.Length);
        foreach (var v in values)
        {
            (v ?? SqlValue.Null).Encode(w);
        }
    }

    private static SqlValue[] ReadValues(CborReader r)
    {
        var row = new SqlValue[r.ReadArrayHeader()];
        for (int i = 0; i < row.Length; i++)
        {
            row[i] = SqlValue.Decode(r);
        }
        return row;
    }

    internal static SqlExecResult DecodeExec(byte[] data)
    {
        var r = new CborReader(data);
        ulong rows = 0;
        long lastId = 0;
        int n = r.ReadMapHeader();
        for (int i = 0; i < n; i++)
        {
            switch (r.ReadUInt())
            {
                case 0:
                    rows = r.ReadUInt();
                    break;
                case 1:
                    lastId = r.ReadInt();
                    break;
                default:
                    Value.Decode(r);
                    break;
            }
        }
        return new SqlExecResult { RowsAffected = rows, LastInsertId = lastId };
    }

    internal static SqlQueryResult DecodeQuery(byte[] data)
    {
        var r = new CborReader(data);
        var columns = Array.Empty<string>();
        var rows = Array.Empty<SqlValue[]>();
        int n = r.ReadMapHeader();
        for (int i = 0; i < n; i++)
        {
            switch (r.ReadUInt())
            {
                case 0:
                    columns = new string[r.ReadArrayHeader()];
                    for (int c = 0; c < columns.Length; c++)
                    {
                        columns[c] = r.ReadText();
                    }
                    break;
                case 1:
                    rows = new SqlValue[r.ReadArrayHeader()][];
                    for (int j = 0; j < rows.Length; j++)
                    {
                        rows[j] = ReadValues(r);
                    }
                    break;
                default:
                    Value.Decode(r);
                    break;
            }
        }
        return new SqlQueryResult { Columns = columns, Rows = rows };
    }

    internal static SqlValue[]? DecodeQueryOne(byte[] data)
    {
        var r = new CborReader(data);
        SqlValue[]? row = null;
        int n = r.ReadMapHeader();
        for (int i = 0; i < n; i++)
        {
            if (r.ReadUInt() == 0)
            {
                row = r.TryReadNull() ? null : ReadValues(r);
            }
            else
            {
                Value.Decode(r);
            }
        }
        return row;
    }

    internal static ulong DecodeTransaction(byte[] data)
    {
        var r = new CborReader(data);
        ulong total = 0;
        int n = r.ReadMapHeader();
        for (int i = 0; i < n; i++)
        {
            if (r.ReadUInt() == 0)
            {
                total = r.ReadUInt();
            }
            else
            {
                Value.Decode(r);
            }
        }
        return total;
    }
}
