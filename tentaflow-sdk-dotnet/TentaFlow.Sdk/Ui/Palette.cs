// ===== File: Ui/Palette.cs - command palette entries of a panel (PanelShell key 12) =====
// Mirrors spec protocol/ui/palette.rs (§10.10): what an open panel adds to
// the dashboard-wide command palette - sections listing items of its
// collections, commands with a label and a Handler, and one section answered
// by the addon through a `latest`-lane action. Core validates the shape
// (ids, limits, results_path root) when the shell arrives.

#nullable enable

using System.Collections.Generic;

namespace TentaFlow.Sdk.Components;

/// <summary>Palette limits and wire names of the spec (`protocol::ui::palette`).</summary>
public static class PaletteLimits
{
    /// <summary>Collection sections one panel declares at most (`PALETTE_MAX_SOURCES`).</summary>
    public const int MaxSources = 8;

    /// <summary>Commands one panel declares at most (`PALETTE_MAX_COMMANDS`).</summary>
    public const int MaxCommands = 64;

    /// <summary>Items of the backend section the client shows (`PALETTE_MAX_RESULTS`).</summary>
    public const int MaxResults = 50;

    /// <summary>Largest <see cref="PaletteBackend.MinQueryChars"/> (`PALETTE_MAX_MIN_QUERY_CHARS`).</summary>
    public const uint MaxMinQueryChars = 32;

    /// <summary>
    /// Action param carrying the typed text of a backend section call
    /// (`PALETTE_QUERY_PARAM`). The addon writes
    /// `{"query": text, "items": [{"id", "title", "subtitle"?}]}` to
    /// <see cref="PaletteBackend.ResultsPath"/>; the client shows the items
    /// only while `query` equals its current text.
    /// </summary>
    public const string QueryParam = "query";
}

/// <summary>`PaletteDecl` (PanelShell key 12).</summary>
public sealed class PaletteDecl
{
    /// <summary>Sections listing collection items; at most 8.</summary>
    public List<PaletteSource> Sources { get; set; } = new();

    /// <summary>Commands; at most 64. Ids are unique across sources and commands.</summary>
    public List<PaletteCommand> Commands { get; set; } = new();

    /// <summary>The section the addon answers; omitted when null.</summary>
    public PaletteBackend? Backend { get; set; }

    public Value ToValue()
    {
        var entries = new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.Array(Sources.ConvertAll(s => s.ToValue()))),
            new(Value.UInt(1), Value.Array(Commands.ConvertAll(c => c.ToValue()))),
        };
        if (Backend != null)
        {
            entries.Add(new(Value.UInt(2), Backend.ToValue()));
        }
        return Value.Map(entries);
    }
}

/// <summary>
/// A palette section listing the items of one collection of the panel that
/// match every condition. Picking one runs `Handler` with `__item` bound to
/// the picked item.
/// </summary>
public sealed class PaletteSource
{
    /// <summary>[a-z0-9_-]{1,64}.</summary>
    public string Id { get; set; } = "";

    public BindRef Label { get; set; } = null!;

    public string CollectionId { get; set; } = "";

    /// <summary>Item field shown and searched as the title, 1..=64 bytes.</summary>
    public string TitleField { get; set; } = "";

    /// <summary>Item field shown under the title; omitted when null.</summary>
    public string? SubtitleField { get; set; }

    /// <summary>AND-ed filter (values literal or bound); always on the wire, also empty.</summary>
    public List<QueryCondition> Conditions { get; set; } = new();

    public Handler Handler { get; set; } = null!;

    public Value ToValue()
    {
        var entries = new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.Text(Id)),
            new(Value.UInt(1), Label.ToValue()),
            new(Value.UInt(2), Value.Text(CollectionId)),
            new(Value.UInt(3), Value.Text(TitleField)),
            new(Value.UInt(5), Value.Array(Conditions.ConvertAll(c => c.ToValue()))),
            new(Value.UInt(6), Handler.ToValue()),
        };
        if (SubtitleField != null)
        {
            entries.Add(new(Value.UInt(4), Value.Text(SubtitleField)));
        }
        return Value.Map(entries);
    }
}

/// <summary>A palette command: a label and the Handler it runs.</summary>
public sealed class PaletteCommand
{
    /// <summary>[a-z0-9_-]{1,64}.</summary>
    public string Id { get; set; } = "";

    public BindRef Label { get; set; } = null!;

    public Handler Handler { get; set; } = null!;

    public Value ToValue() => Value.Map(new List<KeyValuePair<Value, Value>>
    {
        new(Value.UInt(0), Value.Text(Id)),
        new(Value.UInt(1), Label.ToValue()),
        new(Value.UInt(2), Handler.ToValue()),
    });
}

/// <summary>
/// The palette section the addon answers. Once the text has
/// <see cref="MinQueryChars"/> characters the client sends `ActionId` on the
/// `latest` lane with params `{"query": text}`
/// (<see cref="PaletteLimits.QueryParam"/>); picking a result runs `Handler`
/// with `__item` bound to it.
/// </summary>
public sealed class PaletteBackend
{
    public BindRef Label { get; set; } = null!;

    /// <summary>Non-empty action id; Core admits it as a declared action.</summary>
    public string ActionId { get; set; } = "";

    /// <summary>Addon-written path, never under `__ui`, `__item`, `__system` or `__user`.</summary>
    public StatePath ResultsPath { get; set; } = null!;

    /// <summary>0..=32 characters before the first call.</summary>
    public uint MinQueryChars { get; set; }

    public Handler Handler { get; set; } = null!;

    public Value ToValue() => Value.Map(new List<KeyValuePair<Value, Value>>
    {
        new(Value.UInt(0), Label.ToValue()),
        new(Value.UInt(1), Value.Text(ActionId)),
        new(Value.UInt(2), ResultsPath.ToValue()),
        new(Value.UInt(3), Value.UInt(MinQueryChars)),
        new(Value.UInt(4), Handler.ToValue()),
    });
}
