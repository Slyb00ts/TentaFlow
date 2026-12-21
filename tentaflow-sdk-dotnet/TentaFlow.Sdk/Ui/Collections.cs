// ===== File: Ui/Collections.cs - panel collections: declaration, cursor, delta, chunking =====
// Mirrors spec protocol/ui/collection.rs and the collection part of
// protocol/ui/panel.rs (§6.9): CollectionDecl (PanelShell key 9, with the
// N3 `derive` key 2), CollectionCursor + PanelOpenContext (key 8
// `collection_cursors`, key 9 `ui_state`) and the CollectionDelta payload (0x0124) with the
// shared continuity rule. CollectionDelta.Chunk splits one large update into
// deltas that each stay within COLLECTION_CHUNK_TARGET_BYTES and
// COLLECTION_DELTA_MAX_ITEMS.

#nullable enable

using System;
using System.Collections.Generic;
using System.Text;
using TentaFlow.Sdk.Cbor;

namespace TentaFlow.Sdk.Components;

/// <summary>Collection limits of the spec (`protocol::ui::collection`).</summary>
public static class CollectionLimits
{
    /// <summary>Items one collection keeps at most (`COLLECTION_MAX_ITEMS`).</summary>
    public const uint MaxItems = 10_000;

    /// <summary>upserts + removes of one delta (`COLLECTION_DELTA_MAX_ITEMS`).</summary>
    public const int DeltaMaxItems = 4096;

    /// <summary>Encoded size one delta aims below (`COLLECTION_CHUNK_TARGET_BYTES`, 960 KiB).</summary>
    public const int ChunkTargetBytes = 960 * 1024;

    /// <summary>Collections one panel may declare (`PANEL_MAX_COLLECTIONS`).</summary>
    public const int PanelMaxCollections = 8;

    /// <summary>Byte length of a collection id (`COLLECTION_ID_MAX_LEN`).</summary>
    public const int CollectionIdMaxLen = 64;

    /// <summary>Byte length of an item id (`ITEM_ID_MAX_LEN`).</summary>
    public const int ItemIdMaxLen = 128;

    /// <summary>The text field every item map carries (`ITEM_ID_FIELD`).</summary>
    public const string ItemIdField = "id";

    /// <summary>
    /// Field of a derived collection's items holding how many source items
    /// carry the value (`DERIVED_COUNT_FIELD`); the value itself is the `id`.
    /// </summary>
    public const string DerivedCountField = "count";

    /// <summary>
    /// Byte length of an item field name in a derive, a condition or a
    /// palette source (`ITEM_FIELD_MAX_LEN`).
    /// </summary>
    public const int ItemFieldMaxLen = 64;

    /// <summary>Sort presets one CollectionQuery offers at most (`QUERY_MAX_SORT_PRESETS`).</summary>
    public const int QueryMaxSortPresets = 8;

    /// <summary>True for a field name of 1..=64 UTF-8 bytes (`is_valid_item_field`).</summary>
    public static bool IsValidItemField(string name)
    {
        var len = Encoding.UTF8.GetByteCount(name);
        return len > 0 && len <= ItemFieldMaxLen;
    }

    /// <summary>True for an id matching [a-z0-9_-]{1,64}.</summary>
    public static bool IsValidCollectionId(string id)
    {
        if (id.Length == 0 || id.Length > CollectionIdMaxLen)
        {
            return false;
        }
        foreach (var c in id)
        {
            if (!((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '_' || c == '-'))
            {
                return false;
            }
        }
        return true;
    }
}

/// <summary>`CollectionDecl` (PanelShell key 9).</summary>
public sealed class CollectionDecl
{
    /// <summary>[a-z0-9_-]{1,64}, unique in the panel.</summary>
    public string Id { get; set; } = "";

    /// <summary>
    /// Items the client keeps at most: 1..=10000. For a derived collection
    /// it caps the values the client computes (the largest counts win).
    /// </summary>
    public uint MaxItems { get; set; } = CollectionLimits.MaxItems;

    /// <summary>
    /// Key 2: the client computes this collection from another one instead
    /// of receiving deltas. Core refuses a CollectionDelta for it. Omitted
    /// when null, so a plain declaration keeps its N2 bytes.
    /// </summary>
    public CollectionDerive? Derive { get; set; }

    /// <summary>Whether the client computes the items (`is_derived`).</summary>
    public bool IsDerived => Derive != null;

    public Value ToValue()
    {
        var entries = new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.Text(Id)),
            new(Value.UInt(1), Value.UInt(MaxItems)),
        };
        if (Derive != null)
        {
            entries.Add(new(Value.UInt(2), Derive.ToValue()));
        }
        return Value.Map(entries);
    }
}

/// <summary>
/// `CollectionDerive` (CollectionDecl key 2): one item `{id, count}` per
/// distinct value of `Field` over the source items matching every condition.
/// A text field counts as one value, an array field counts each element; a
/// value longer than 128 bytes is skipped. Items are written with
/// <see cref="CollectionLimits.DerivedCountField"/> as the count key.
/// </summary>
public sealed class CollectionDerive
{
    /// <summary>Id of the source collection; never the derived one itself.</summary>
    public string Source { get; set; } = "";

    /// <summary>Top-level item field of the source, 1..=64 bytes.</summary>
    public string Field { get; set; } = "";

    /// <summary>
    /// AND-ed filter over the source items (at most 16, values literal or
    /// bound). Omitted from the wire when empty, like Rust.
    /// </summary>
    public List<QueryCondition> Conditions { get; set; } = new();

    public Value ToValue()
    {
        var entries = new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.Text(Source)),
            new(Value.UInt(1), Value.Text(Field)),
        };
        if (Conditions.Count > 0)
        {
            entries.Add(new(Value.UInt(2), Value.Array(Conditions.ConvertAll(c => c.ToValue()))));
        }
        return Value.Map(entries);
    }
}

/// <summary>What a holder at a cursor does with a delta (`DeltaContinuity`).</summary>
public enum DeltaContinuity
{
    /// <summary>Apply it; the holder's cursor becomes the delta's `Seq`.</summary>
    Apply,

    /// <summary>The holder already has everything up to `Seq`: skip it.</summary>
    AlreadyHeld,

    /// <summary>Changes between the cursor and `BaseSeq` are missing.</summary>
    Gap,
}

/// <summary>
/// What a holder has of one collection, as the continuity rule sees it
/// (`DeltaCursor`). Not on the wire.
/// </summary>
/// <param name="Seq">`Seq` of the last applied delta, or the cursor reported in PanelOpen.</param>
/// <param name="Resetting">A reset chunk without `FinalChunk` was applied and its last chunk has not arrived.</param>
/// <param name="Reported">`Seq` is the cursor reported in PanelOpen and no delta was applied since.</param>
/// <param name="Origin">Opaque store identity assigned by Core.</param>
public readonly record struct DeltaCursor(ulong Seq, bool Resetting, bool Reported, ulong? Origin)
{
    /// <summary>A cursor some delta of this panel session left behind.</summary>
    public static DeltaCursor At(ulong seq, ulong? origin = null) => new(seq, false, false, origin);

    /// <summary>The cursor sent in `PanelOpenContext.CollectionCursors`.</summary>
    public static DeltaCursor FromReport(ulong seq, ulong? origin = null) => new(seq, false, true, origin);
}

/// <summary>Last `seq` of a collection the client holds.</summary>
public sealed class CollectionCursor
{
    public string CollectionId { get; set; } = "";
    public ulong Seq { get; set; }
    public ulong? Origin { get; set; }

    public Value ToValue()
    {
        var fields = new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.Text(CollectionId)),
            new(Value.UInt(1), Value.UInt(Seq)),
        };
        if (Origin is ulong origin)
        {
            fields.Add(new(Value.UInt(2), Value.UInt(origin)));
        }
        return Value.Map(fields);
    }

    internal static CollectionCursor FromValue(Value v)
    {
        var cursor = new CollectionCursor();
        bool hasId = false, hasSeq = false;
        foreach (var (key, value) in v.AsMap)
        {
            switch (WireKey(key))
            {
                case 0:
                    cursor.CollectionId = value.AsText;
                    hasId = true;
                    break;
                case 1:
                    cursor.Seq = value.AsUInt;
                    hasSeq = true;
                    break;
                case 2:
                    cursor.Origin = value.AsUInt;
                    break;
            }
        }
        if (!hasId || !hasSeq)
        {
            throw new FormatException("CollectionCursor: missing collection_id or seq");
        }
        return cursor;
    }

    internal static ulong WireKey(Value key) =>
        key.Kind == Value.ValueKind.UInt ? key.AsUInt : ulong.MaxValue;
}

/// <summary>Client viewport reported in <see cref="PanelOpenContext"/>.</summary>
public sealed class Viewport
{
    public uint WidthPx { get; set; }
    public uint HeightPx { get; set; }
    public double Density { get; set; } = 1.0;

    public Value ToValue() => Value.Map(new List<KeyValuePair<Value, Value>>
    {
        new(Value.UInt(0), Value.UInt(WidthPx)),
        new(Value.UInt(1), Value.UInt(HeightPx)),
        new(Value.UInt(2), Value.Float(Density)),
    });
}

/// <summary>
/// `PanelOpenContext` (§6.2): who opens the panel and how. Key 8
/// `collection_cursors` tells the addon from which `seq` each collection the
/// client still holds continues; no cursor (or one the addon cannot
/// continue) is answered with a `reset` delta. Key 9 `ui_state` holds the
/// `__ui` values the client kept for the panel (its persisted paths; Core
/// keeps only `__ui` paths, at most 64 values of 16 KiB together), so
/// `OnPanelOpen` can render the restored view, e.g. the active tab's content.
/// </summary>
public sealed class PanelOpenContext
{
    public string UserId { get; set; } = "";
    public string Locale { get; set; } = "";
    public string Theme { get; set; } = "";
    public Viewport Viewport { get; set; } = new();
    public string? DeepLink { get; set; }
    public bool PrefersReducedMotion { get; set; }
    public bool PrefersHighContrast { get; set; }
    public ulong AssignedEpoch { get; set; }
    public List<CollectionCursor> CollectionCursors { get; set; } = new();
    public List<StateEntry> UiState { get; set; } = new();

    /// <summary>
    /// The kept value of the dotted `__ui` path (`"__ui.active_tab"`), or null
    /// when the client sent none.
    /// </summary>
    public Value? UiValue(string dottedPath)
    {
        foreach (var e in UiState)
        {
            if (e.Path.ToDotted() == dottedPath)
            {
                return e.Value;
            }
        }
        return null;
    }

    /// <summary>Cursor of one collection, or null when the client holds none.</summary>
    public ulong? CursorOf(string collectionId)
    {
        foreach (var c in CollectionCursors)
        {
            if (c.CollectionId == collectionId)
            {
                return c.Seq;
            }
        }
        return null;
    }

    public Value ToValue()
    {
        var entries = new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.Text(UserId)),
            new(Value.UInt(1), Value.Text(Locale)),
            new(Value.UInt(2), Value.Text(Theme)),
            new(Value.UInt(3), Viewport.ToValue()),
            new(Value.UInt(5), Value.Bool(PrefersReducedMotion)),
            new(Value.UInt(6), Value.Bool(PrefersHighContrast)),
            new(Value.UInt(7), Value.UInt(AssignedEpoch)),
        };
        if (DeepLink != null)
        {
            entries.Add(new(Value.UInt(4), Value.Text(DeepLink)));
        }
        if (CollectionCursors.Count > 0)
        {
            entries.Add(new(Value.UInt(8),
                Value.Array(CollectionCursors.ConvertAll(c => c.ToValue()))));
        }
        if (UiState.Count > 0)
        {
            entries.Add(new(Value.UInt(9), Value.Array(UiState.ConvertAll(e => e.ToValue()))));
        }
        return Value.Map(entries);
    }

    /// <summary>
    /// Decodes the CBOR map. Unknown keys are skipped, like the spec's derived
    /// decoder, so a newer Core's additions do not break an older addon.
    /// </summary>
    public static PanelOpenContext Decode(byte[] cbor)
    {
        var reader = new CborReader(cbor);
        var map = Value.Decode(reader);
        if (!reader.AtEnd)
        {
            throw new FormatException("PanelOpenContext: trailing bytes");
        }
        var ctx = new PanelOpenContext();
        var seen = 0;
        foreach (var (key, value) in map.AsMap)
        {
            switch (CollectionCursor.WireKey(key))
            {
                case 0:
                    ctx.UserId = value.AsText;
                    seen |= 1 << 0;
                    break;
                case 1:
                    ctx.Locale = value.AsText;
                    seen |= 1 << 1;
                    break;
                case 2:
                    ctx.Theme = value.AsText;
                    seen |= 1 << 2;
                    break;
                case 3:
                    ctx.Viewport = DecodeViewport(value);
                    seen |= 1 << 3;
                    break;
                case 4:
                    ctx.DeepLink = value.Kind == Value.ValueKind.Null ? null : value.AsText;
                    break;
                case 5:
                    ctx.PrefersReducedMotion = value.AsBool;
                    seen |= 1 << 5;
                    break;
                case 6:
                    ctx.PrefersHighContrast = value.AsBool;
                    seen |= 1 << 6;
                    break;
                case 7:
                    ctx.AssignedEpoch = value.AsUInt;
                    seen |= 1 << 7;
                    break;
                case 8:
                    ctx.CollectionCursors = value.AsArray.ConvertAll(CollectionCursor.FromValue);
                    break;
                case 9:
                    ctx.UiState = value.AsArray.ConvertAll(DecodeStateEntry);
                    break;
            }
        }
        const int required = 0b1110_1111;
        if ((seen & required) != required)
        {
            throw new FormatException("PanelOpenContext: missing a required field");
        }
        return ctx;
    }

    private static StateEntry DecodeStateEntry(Value v)
    {
        var entry = new StateEntry();
        foreach (var (key, value) in v.AsMap)
        {
            switch (CollectionCursor.WireKey(key))
            {
                case 0: entry.Path = StatePath.FromValue(value); break;
                case 1: entry.Value = value; break;
                default: throw new FormatException("StateEntry: unknown key");
            }
        }
        return entry;
    }

    private static Viewport DecodeViewport(Value v)
    {
        var viewport = new Viewport();
        foreach (var (key, value) in v.AsMap)
        {
            switch (CollectionCursor.WireKey(key))
            {
                case 0:
                    viewport.WidthPx = checked((uint)value.AsUInt);
                    break;
                case 1:
                    viewport.HeightPx = checked((uint)value.AsUInt);
                    break;
                case 2:
                    viewport.Density = value.AsFloat;
                    break;
            }
        }
        return viewport;
    }
}

/// <summary>
/// `CollectionDelta` (0x0124). Outside the state revision chain: `Seq` is
/// the addon's durable version of the collection's data. A delta applies to
/// a client holding `BaseSeq` and leaves it at `Seq`; with `Reset` the client
/// drops every item first. Until `FinalChunk` the client shows the
/// collection as loading. Core stamps `PanelEpoch` per recipient.
/// </summary>
public sealed class CollectionDelta : IUiPayload
{
    public string AddonId { get; set; } = "";
    public string PanelId { get; set; } = "";
    public ulong PanelEpoch { get; set; }
    public string CollectionId { get; set; } = "";
    public ulong BaseSeq { get; set; }
    public ulong Seq { get; set; }
    public ulong? Origin { get; set; }

    /// <summary>Whole items: maps with a text "id" of 1..128 bytes.</summary>
    public List<Value> Upserts { get; set; } = new();

    /// <summary>Ids to drop; an unknown id is not an error. Empty with Reset.</summary>
    public List<string> Removes { get; set; } = new();

    public bool Reset { get; set; }
    public bool FinalChunk { get; set; } = true;

    public UiTag Tag => UiTag.CollectionDelta;

    /// <summary>
    /// The one continuity rule shared by Core, the browser and the SDKs
    /// (`CollectionDelta::continuity`). Outside a reset: a delta ending at or
    /// before the cursor is already held; one starting at or before it
    /// applies (an overlapping window re-applies whole items, which is
    /// idempotent); one starting after it leaves a gap. A chunked reset is one
    /// transaction: while it is in progress only its next chunk
    /// (`BaseSeq == cursor`) continues and any other newer non-reset delta is
    /// a gap. A reset at or below the cursor is a late, older one and already
    /// held, except as the first delta after PanelOpen; a newer reset applies.
    /// </summary>
    public DeltaContinuity Continuity(DeltaCursor cursor)
    {
        if (Origin != cursor.Origin)
        {
            return Reset ? DeltaContinuity.Apply : DeltaContinuity.Gap;
        }
        if (Reset && cursor.Reported)
        {
            return DeltaContinuity.Apply;
        }
        if (Seq <= cursor.Seq)
        {
            return DeltaContinuity.AlreadyHeld;
        }
        if (Reset)
        {
            return DeltaContinuity.Apply;
        }
        bool continues = cursor.Resetting ? BaseSeq == cursor.Seq : BaseSeq <= cursor.Seq;
        return continues ? DeltaContinuity.Apply : DeltaContinuity.Gap;
    }

    /// <summary>
    /// The holder's cursor after applying this delta on top of `before`
    /// (null: nothing known). Only a reset opens the transaction and its
    /// final chunk closes it (`CollectionDelta::cursor_after`).
    /// </summary>
    public DeltaCursor CursorAfter(DeltaCursor? before) =>
        new(Seq, !FinalChunk && (Reset || (before?.Resetting ?? false)), false, Origin);

    public Value BodyToValue()
    {
        var fields = new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.Text(AddonId)),
            new(Value.UInt(1), Value.Text(PanelId)),
            new(Value.UInt(2), Value.UInt(PanelEpoch)),
            new(Value.UInt(3), Value.Text(CollectionId)),
            new(Value.UInt(4), Value.UInt(BaseSeq)),
            new(Value.UInt(5), Value.UInt(Seq)),
            new(Value.UInt(6), Value.Array(Upserts)),
            new(Value.UInt(7), Value.Array(Removes.ConvertAll(Value.Text))),
            new(Value.UInt(8), Value.Bool(Reset)),
            new(Value.UInt(9), Value.Bool(FinalChunk)),
        };
        if (Origin is ulong origin)
        {
            fields.Add(new(Value.UInt(10), Value.UInt(origin)));
        }
        return Value.Map(fields);
    }

    /// <summary>
    /// Splits one update of a collection into deltas the client applies in
    /// order. Each encoded delta stays within
    /// <see cref="CollectionLimits.ChunkTargetBytes"/> and
    /// <see cref="CollectionLimits.DeltaMaxItems"/>; removes go first, then
    /// upserts, in the given order. Chunk i continues chunk i-1: it carries
    /// `BaseSeq = baseSeq + i` and `Seq = baseSeq + i + 1`, so the collection
    /// ends at `baseSeq + count` (the last delta's <see cref="Seq"/>), which
    /// the addon keeps as its new cursor. Only the first chunk carries
    /// `reset`, only the last `final_chunk`. An update without items still
    /// yields one delta (with `reset` it empties the collection).
    /// </summary>
    /// <exception cref="ArgumentException">
    /// Invalid collection id, removes with reset, an item that is not a map
    /// with a valid text id, an id given twice, or one item that alone does
    /// not fit a chunk.
    /// </exception>
    public static List<CollectionDelta> Chunk(
        string addonId,
        string panelId,
        ulong panelEpoch,
        string collectionId,
        ulong baseSeq,
        IReadOnlyList<Value> upserts,
        IReadOnlyList<string> removes,
        bool reset)
    {
        if (!CollectionLimits.IsValidCollectionId(collectionId))
        {
            throw new ArgumentException("collection id must match [a-z0-9_-]{1,64}", nameof(collectionId));
        }
        if (reset && removes.Count > 0)
        {
            throw new ArgumentException("a reset update carries no removes", nameof(removes));
        }

        var ids = new HashSet<string>(StringComparer.Ordinal);
        var removeCost = new int[removes.Count];
        for (int i = 0; i < removes.Count; i++)
        {
            var id = removes[i];
            CheckItemId(id, nameof(removes));
            if (!ids.Add(id))
            {
                throw new ArgumentException($"item id '{id}' appears twice in one update", nameof(removes));
            }
            removeCost[i] = Value.Text(id).ToCborBytes().Length;
        }
        var upsertCost = new int[upserts.Count];
        for (int i = 0; i < upserts.Count; i++)
        {
            var id = ItemId(upserts[i]);
            if (!ids.Add(id))
            {
                throw new ArgumentException($"item id '{id}' appears twice in one update", nameof(upserts));
            }
            upsertCost[i] = upserts[i].ToCborBytes().Length;
        }

        // Fixed part of one encoded [tag, body]: both seqs at their widest
        // (9 bytes) and two bytes of growth for each array header (an empty
        // array is 1 byte, up to 4096 items 3 bytes).
        var empty = new CollectionDelta
        {
            AddonId = addonId,
            PanelId = panelId,
            PanelEpoch = panelEpoch,
            CollectionId = collectionId,
            BaseSeq = ulong.MaxValue,
            Seq = ulong.MaxValue,
        };
        int overhead = UiPayloadEncoder.Encode(empty).Length + 4;
        int budget = CollectionLimits.ChunkTargetBytes - overhead;

        var chunks = new List<CollectionDelta>();
        CollectionDelta? current = null;
        int used = 0;

        CollectionDelta Place(int cost)
        {
            if (cost > budget)
            {
                throw new ArgumentException(
                    $"one item of {cost} bytes does not fit a delta of {CollectionLimits.ChunkTargetBytes} bytes");
            }
            if (current == null
                || current.Upserts.Count + current.Removes.Count >= CollectionLimits.DeltaMaxItems
                || used + cost > budget)
            {
                current = new CollectionDelta
                {
                    AddonId = addonId,
                    PanelId = panelId,
                    PanelEpoch = panelEpoch,
                    CollectionId = collectionId,
                };
                chunks.Add(current);
                used = 0;
            }
            used += cost;
            return current;
        }

        for (int i = 0; i < removes.Count; i++)
        {
            Place(removeCost[i]).Removes.Add(removes[i]);
        }
        for (int i = 0; i < upserts.Count; i++)
        {
            Place(upsertCost[i]).Upserts.Add(upserts[i]);
        }
        if (chunks.Count == 0)
        {
            Place(0);
        }

        if ((ulong)chunks.Count > ulong.MaxValue - baseSeq)
        {
            throw new ArgumentException("seq would overflow u64", nameof(baseSeq));
        }
        for (int i = 0; i < chunks.Count; i++)
        {
            chunks[i].BaseSeq = baseSeq + (ulong)i;
            chunks[i].Seq = baseSeq + (ulong)i + 1;
            chunks[i].Reset = reset && i == 0;
            chunks[i].FinalChunk = i == chunks.Count - 1;
        }
        return chunks;
    }

    private static string ItemId(Value item)
    {
        if (item.Kind != Value.ValueKind.Map)
        {
            throw new ArgumentException("every upsert must be a map", "upserts");
        }
        string? found = null;
        foreach (var (key, value) in item.AsMap)
        {
            if (key.Kind == Value.ValueKind.Text && key.AsText == CollectionLimits.ItemIdField)
            {
                if (found != null || value.Kind != Value.ValueKind.Text)
                {
                    throw new ArgumentException("every item needs one text id", "upserts");
                }
                found = value.AsText;
            }
        }
        if (found == null)
        {
            throw new ArgumentException("every item needs one text id", "upserts");
        }
        CheckItemId(found, "upserts");
        return found;
    }

    private static void CheckItemId(string id, string param)
    {
        var len = Encoding.UTF8.GetByteCount(id);
        if (len == 0 || len > CollectionLimits.ItemIdMaxLen)
        {
            throw new ArgumentException("an item id takes 1..=128 bytes", param);
        }
    }
}
