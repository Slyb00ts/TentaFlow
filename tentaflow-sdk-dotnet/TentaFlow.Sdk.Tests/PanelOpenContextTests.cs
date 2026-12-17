// ===== File: PanelOpenContextTests.cs - panel-open context passed by the five-argument export =====
// The host hands `tentaflow_on_panel_open` the canonical CBOR of the spec's
// `PanelOpenContext` (or nothing). These tests run the same decode the export
// does: no bytes = no context, locale and collection cursors are read, a
// key a newer Core adds is skipped instead of failing the open, and a state
// path in the retired `{kind, value}` segment form is refused.

#nullable enable

using System.Collections.Generic;
using TentaFlow.Sdk.Components;
using Xunit;

namespace TentaFlow.Sdk.Tests;

public class PanelOpenContextTests
{
    // Every required key (0-3, 5-7) of the spec map, as Core writes it.
    private static List<KeyValuePair<Value, Value>> RequiredEntries(string locale) => new()
    {
        new(Value.UInt(0), Value.Text("user-7")),
        new(Value.UInt(1), Value.Text(locale)),
        new(Value.UInt(2), Value.Text("light")),
        new(Value.UInt(3), Value.Map(new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.UInt(1920)),
            new(Value.UInt(1), Value.UInt(1080)),
            new(Value.UInt(2), Value.Float(1.5)),
        })),
        new(Value.UInt(5), Value.Bool(false)),
        new(Value.UInt(6), Value.Bool(false)),
        new(Value.UInt(7), Value.UInt(42)),
    };

    [Fact]
    public void EmptyContextBytesMeanNoContext()
    {
        Assert.Null(Exports.DecodePanelOpenContext(System.ReadOnlySpan<byte>.Empty));
    }

    [Fact]
    public void ContextCarriesLocaleAndCursors()
    {
        var entries = RequiredEntries("de-DE");
        entries.Add(new(Value.UInt(8), Value.Array(new List<Value>
        {
            new CollectionCursor { CollectionId = "notes", Seq = 120 }.ToValue(),
            new CollectionCursor { CollectionId = "tags", Seq = 3 }.ToValue(),
        })));
        var bytes = Value.Map(entries).ToCborBytes();

        var ctx = Exports.DecodePanelOpenContext(bytes);

        Assert.NotNull(ctx);
        Assert.Equal("de-DE", ctx!.Locale);
        Assert.Equal("user-7", ctx.UserId);
        Assert.Equal(42ul, ctx.AssignedEpoch);
        Assert.Equal(2, ctx.CollectionCursors.Count);
        Assert.Equal(120ul, ctx.CursorOf("notes"));
        Assert.Equal(3ul, ctx.CursorOf("tags"));
        Assert.Null(ctx.CursorOf("missing"));
    }

    [Fact]
    public void ContextCarriesTheKeptUiValues()
    {
        var entries = RequiredEntries("pl-PL");
        entries.Add(new(Value.UInt(9), Value.Array(new List<Value>
        {
            new StateEntry(StatePath.Ui("active_tab"), Value.Text("n1")).ToValue(),
            new StateEntry(StatePath.Ui("split").Index(0), Value.UInt(320)).ToValue(),
        })));
        var bytes = Value.Map(entries).ToCborBytes();

        var ctx = Exports.DecodePanelOpenContext(bytes);

        Assert.NotNull(ctx);
        Assert.Equal(2, ctx!.UiState.Count);
        Assert.Equal("n1", ctx.UiValue("__ui.active_tab")!.AsText);
        Assert.Equal(320ul, ctx.UiValue("__ui.split.0")!.AsUInt);
        Assert.Null(ctx.UiValue("__ui.tabs"));
    }

    [Fact]
    public void UnknownKeysAreSkipped()
    {
        var entries = RequiredEntries("pl-PL");
        // Keys a newer Core could append: an integer key past 9 with a nested
        // value, and a text key the spec never uses.
        entries.Add(new(Value.UInt(10), Value.Map(new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.Array(new List<Value> { Value.UInt(1), Value.Text("x") })),
        })));
        entries.Add(new(Value.Text("future"), Value.Bool(true)));
        entries.Add(new(Value.UInt(8), Value.Array(new List<Value>
        {
            new CollectionCursor { CollectionId = "notes", Seq = 5 }.ToValue(),
        })));
        var bytes = Value.Map(entries).ToCborBytes();

        var ctx = Exports.DecodePanelOpenContext(bytes);

        Assert.NotNull(ctx);
        Assert.Equal("pl-PL", ctx!.Locale);
        Assert.Equal(1920u, ctx.Viewport.WidthPx);
        Assert.Equal(5ul, ctx.CursorOf("notes"));
    }

    [Fact]
    public void OldFormPathSegmentIsRefused()
    {
        // `__ui.tab` with its segments as the retired `{"kind": "key", "value": ...}`
        // maps instead of bare tstr keys.
        static Value OldKey(string key) => Value.MapOf(
            ("kind", Value.Text("key")),
            ("value", Value.Text(key)));
        var entries = RequiredEntries("pl-PL");
        entries.Add(new(Value.UInt(9), Value.Array(new List<Value>
        {
            Value.Map(new List<KeyValuePair<Value, Value>>
            {
                new(Value.UInt(0), Value.Array(new List<Value> { OldKey("__ui"), OldKey("tab") })),
                new(Value.UInt(1), Value.Text("list")),
            }),
        })));
        var bytes = Value.Map(entries).ToCborBytes();

        Assert.Throws<System.FormatException>(() => Exports.DecodePanelOpenContext(bytes));
    }
}
