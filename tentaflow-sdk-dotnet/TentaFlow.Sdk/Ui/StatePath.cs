// ===== File: Ui/StatePath.cs - typed state path + BindRef helpers =====
// StatePath is a CBOR array of PathSegments (spec protocol/ui/bind.rs): a
// key segment is a bare tstr, an index segment a bare uint - the CBOR type is
// the discriminant, so PathSegment is not a union map and lives here, not in
// Components.g.cs. BindRef is a generated tagged union; this file adds the
// array wrapper and ergonomics: the
// reserved `__ui` / `__item` roots, dotted paths, i18n references and the
// N3 collection references (collection_count, collection_field), the value
// switch (match) and the map builder (record).

#nullable enable

using System.Collections.Generic;

namespace TentaFlow.Sdk.Components;

/// <summary>One segment of a <see cref="StatePath"/>: a map key or an array index.</summary>
public abstract class PathSegment
{
    private protected PathSegment()
    {
    }

    public abstract Value ToValue();
}

/// <summary>A map-key segment, on the wire a bare tstr.</summary>
public sealed class PathSegmentKey : PathSegment
{
    public string Value { get; set; } = "";

    public override Value ToValue() => Components.Value.Text(Value);
}

/// <summary>An array-index segment, on the wire a bare uint.</summary>
public sealed class PathSegmentIndex : PathSegment
{
    public uint Value { get; set; }

    public override Value ToValue() => Components.Value.UInt(Value);
}

public sealed class StatePath
{
    /// <summary>
    /// Client-owned view state (open tab, split size, expanded nodes). Only
    /// the browser writes it; the addon gives defaults in
    /// <see cref="PanelShell.Ui"/> and reads it through
    /// <see cref="HandlerBackend.IncludeState"/> / <see cref="HandlerBoth.IncludeState"/>.
    /// </summary>
    public const string UiRoot = "__ui";

    /// <summary>
    /// Not a state root: a path starting with it is relative to the item a
    /// template is instantiated for. Read-only, valid only inside a template.
    /// </summary>
    public const string ItemRoot = "__item";

    public List<PathSegment> Segments { get; } = new();

    public StatePath()
    {
    }

    public StatePath(IEnumerable<PathSegment> segments)
    {
        Segments.AddRange(segments);
    }

    /// <summary>Builds a path of map-key segments: Keys("a", "b") → a.b</summary>
    public static StatePath Keys(params string[] keys)
    {
        var path = new StatePath();
        foreach (var k in keys)
        {
            path.Segments.Add(new PathSegmentKey { Value = k });
        }
        return path;
    }

    /// <summary>
    /// A path of map-key segments from a dotted string, like the Rust SDK's
    /// `state_path`: Dotted("__ui.active_tab") → __ui.active_tab. Empty
    /// segments are dropped; array indices need <see cref="Index"/>.
    /// </summary>
    public static StatePath Dotted(string dotted) =>
        Keys(dotted.Split('.', System.StringSplitOptions.RemoveEmptyEntries));

    /// <summary>A path under the client-owned root: Ui("tab") → __ui.tab</summary>
    public static StatePath Ui(params string[] keys) => Rooted(UiRoot, keys);

    /// <summary>A template path relative to the rendered item: Item("title") → __item.title</summary>
    public static StatePath Item(params string[] keys) => Rooted(ItemRoot, keys);

    private static StatePath Rooted(string root, string[] keys)
    {
        var path = new StatePath().Key(root);
        foreach (var k in keys)
        {
            path.Key(k);
        }
        return path;
    }

    public StatePath Key(string key)
    {
        Segments.Add(new PathSegmentKey { Value = key });
        return this;
    }

    public StatePath Index(uint index)
    {
        Segments.Add(new PathSegmentIndex { Value = index });
        return this;
    }

    public Value ToValue()
    {
        var items = new List<Value>(Segments.Count);
        foreach (var seg in Segments)
        {
            items.Add(seg.ToValue());
        }
        return Value.Array(items);
    }

    /// <summary>
    /// Decodes the wire array of bare segments (tstr key, uint index).
    /// Throws <see cref="System.FormatException"/> on any other CBOR type,
    /// including the retired `{kind, value}` segment map.
    /// </summary>
    public static StatePath FromValue(Value v)
    {
        var path = new StatePath();
        foreach (var seg in v.AsArray)
        {
            switch (seg.Kind)
            {
                case Value.ValueKind.Text:
                    path.Key(seg.AsText);
                    break;
                case Value.ValueKind.UInt when seg.AsUInt <= uint.MaxValue:
                    path.Index((uint)seg.AsUInt);
                    break;
                default:
                    throw new System.FormatException(
                        "StatePath: a segment must be a text key or an unsigned 32-bit index");
            }
        }
        return path;
    }

    /// <summary>
    /// The dotted spelling (`__ui.split.0`): keys and indices joined by `.`,
    /// the same text `include_state` parameters are keyed by.
    /// </summary>
    public string ToDotted()
    {
        var parts = new List<string>(Segments.Count);
        foreach (var seg in Segments)
        {
            parts.Add(seg switch
            {
                PathSegmentKey key => key.Value,
                PathSegmentIndex index => index.Value.ToString(System.Globalization.CultureInfo.InvariantCulture),
                _ => throw new System.InvalidOperationException("StatePath: unknown segment"),
            });
        }
        return string.Join(".", parts);
    }
}

/// <summary>Limits of the client-side list operations (§10.3).</summary>
public static class ListLimits
{
    /// <summary>
    /// Largest `max_len` of a <see cref="LocalActionListAdd"/> (`LIST_MAX_LEN`);
    /// it must be 1..=256.
    /// </summary>
    public const uint MaxLen = 256;
}

/// <summary>Ergonomic constructors for BindRef (generated tagged union).</summary>
public static class Bind
{
    /// <summary>Literal text value.</summary>
    public static BindRef Lit(string text) =>
        new BindRefLiteral { Value = Value.Text(text) };

    /// <summary>Literal arbitrary value.</summary>
    public static BindRef Lit(Value value) =>
        new BindRefLiteral { Value = value };

    /// <summary>Bound to a state path of map keys.</summary>
    public static BindRef State(params string[] keys) =>
        new BindRefBound { Path = StatePath.Keys(keys) };

    public static BindRef State(StatePath path) =>
        new BindRefBound { Path = path };

    /// <summary>Bound to a field of the rendered item (templates only): __item.keys</summary>
    public static BindRef Item(params string[] keys) =>
        new BindRefBound { Path = StatePath.Item(keys) };

    /// <summary>
    /// Text of `key` from the panel's <see cref="I18nTable"/>; `args` fill
    /// its `{name}` and plural `{name|one|few|many}` places (at most 8, each
    /// a literal or a bound path, never another i18n reference). Without
    /// args the reference encodes no `args` key, exactly like Rust.
    /// </summary>
    public static BindRef I18n(string key, params I18nArg[] args) =>
        new BindRefI18n { Key = key, Args = args.Length == 0 ? null : new List<I18nArg>(args) };

    /// <summary>One i18n argument: `name` is [a-z0-9_]{1,32}.</summary>
    public static I18nArg Arg(string name, BindRef value) =>
        new() { Name = name, Value = value };

    /// <summary>One literal i18n argument.</summary>
    public static I18nArg Arg(string name, Value value) =>
        new() { Name = name, Value = new BindRefLiteral { Value = value } };

    /// <summary>
    /// Count of the collection's items matching every condition (all items
    /// without conditions); null in the browser while the collection loads.
    /// Without conditions the reference encodes no `conditions` key, exactly
    /// like Rust's `collection_count`.
    /// </summary>
    public static BindRef CollectionCount(string collectionId, params QueryCondition[] conditions) =>
        new BindRefCollectionCount
        {
            CollectionId = collectionId,
            Conditions = conditions.Length == 0 ? null : new List<QueryCondition>(conditions),
        };

    /// <summary>
    /// Top-level `field` of the collection item whose id sits at `idPath`
    /// (an `__ui` path, or `__item` inside a template); null when the id is
    /// absent or no such item is held.
    /// </summary>
    public static BindRef CollectionField(string collectionId, StatePath idPath, string field) =>
        new BindRefCollectionField { CollectionId = collectionId, IdPath = idPath, Field = field };

    /// <summary>
    /// <see cref="CollectionField(string, StatePath, string)"/> with a dotted
    /// id path, like Rust's `collection_field(id, "__ui.active_tab", "title")`.
    /// </summary>
    public static BindRef CollectionField(string collectionId, string idPath, string field) =>
        CollectionField(collectionId, StatePath.Dotted(idPath), field);

    /// <summary>
    /// The `then` of the first case whose value equals the value of `on`,
    /// otherwise `otherwise`; an absent value equals a null `when` (at most
    /// 16 cases, distinct null/bool/integer/text values). `on` is a literal,
    /// bound or collection reference; a case may hold another match (3
    /// levels at most), e.g. a tab label by the row's kind.
    /// </summary>
    public static BindRef Match(BindRef on, BindRef otherwise, params (Value When, BindRef Then)[] cases)
    {
        var list = new List<MatchCase>(cases.Length);
        foreach (var (when, then) in cases)
        {
            list.Add(new MatchCase { When = when, Then = then });
        }
        return new BindRefMatch { On = on, Cases = list, Otherwise = otherwise };
    }

    /// <summary>
    /// A map built from references, e.g. a tab element from a bound id:
    /// `Record(("id", Bind.Item("id")), ("kind", Bind.Lit("note")))`. 1..=16
    /// fields with unique [a-z0-9_]{1,32} names not starting with `__`, each a
    /// literal or a bound path. A list operation compares such maps by their `id`.
    /// </summary>
    public static BindRef Record(params (string Name, BindRef Value)[] fields)
    {
        var list = new List<RecordField>(fields.Length);
        foreach (var (name, value) in fields)
        {
            list.Add(new RecordField { Name = name, Value = value });
        }
        return new BindRefRecord { Fields = list };
    }

    /// <summary>One filter condition with a literal value.</summary>
    public static QueryCondition Where(string field, QueryOp op, Value value) =>
        new() { Field = field, Op = op, Value = new BindRefLiteral { Value = value } };

    /// <summary>One filter condition compared with a bound state path.</summary>
    public static QueryCondition Where(string field, QueryOp op, StatePath path) =>
        new() { Field = field, Op = op, Value = new BindRefBound { Path = path } };
}
