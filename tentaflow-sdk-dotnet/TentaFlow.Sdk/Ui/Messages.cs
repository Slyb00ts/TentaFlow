// ===== File: Ui/Messages.cs - UI-channel wire messages sent by addons =====
// Mirrors spec protocol/ui/{panel,slot,slot_msg,state,ui_payload,shortcut}.rs
// for the addon→host direction of `ui_render_cbor`: PanelShell (with the N2
// keys 7-11: ui, templates, collections, i18n, shortcuts, and the N3 key 12
// palette, see Ui/Palette.cs), SlotContent/Clear/
// Show/Hide, StateSnapshot/StatePatch/StateReset. CollectionDelta lives in
// Ui/Collections.cs. Wire form of a payload is the CBOR array [tag: u16, body].
// PanelShell keys 13 (client) and 14 (client_unavailable) are written by Core
// only, from the package's client module, so an addon never sets them here.

#nullable enable

using System;
using System.Collections.Generic;
using TentaFlow.Sdk.Cbor;

namespace TentaFlow.Sdk.Components;

/// <summary>Wire tags for UI-channel payloads (§6.1 table).</summary>
public enum UiTag : ushort
{
    PanelOpen = 0x0101,
    PanelShell = 0x0102,
    PanelReady = 0x0103,
    PanelError = 0x0104,
    PanelClose = 0x0105,
    PanelReset = 0x0106,
    SlotContent = 0x0110,
    SlotClear = 0x0111,
    SlotShow = 0x0112,
    SlotHide = 0x0113,
    StateSnapshot = 0x0120,
    StatePatch = 0x0121,
    StateReset = 0x0122,
    PatchRejected = 0x0123,
    CollectionDelta = 0x0124,
    Action = 0x0130,
    ActionAck = 0x0131,
    ServerCall = 0x0132,
    ServerReply = 0x0133,
    CancelRead = 0x0134,
    Command = 0x0140,
    Event = 0x0150,
    Batch = 0x0160,
}

/// <summary>A UI-channel message an addon can emit via ui_render_cbor.</summary>
public interface IUiPayload
{
    UiTag Tag { get; }

    Value BodyToValue();
}

public static class UiPayloadEncoder
{
    /// <summary>Encodes the payload as the canonical [tag, body] CBOR tuple.</summary>
    public static byte[] Encode(IUiPayload payload)
    {
        var w = new CborWriter(1024);
        w.WriteArrayHeader(2);
        w.WriteUInt((ushort)payload.Tag);
        payload.BodyToValue().Encode(w);
        return w.ToArray();
    }
}

// -----------------------------------------------------------------------------
// Slot declaration primitives (spec protocol/ui/slot.rs)
// -----------------------------------------------------------------------------

/// <summary>Slot role; on the wire the uint of `wire-numbers.lock`.</summary>
public enum SlotSemantics : ushort
{
    MainContent = 0,
    Modal = 1,
    Drawer = 2,
    Toast = 3,
    SidePanel = 4,
    TabPane = 5,
    Popover = 6,
    Custom = 7,
}

public static class SlotSemanticsWireExtensions
{
    public static Value ToWire(this SlotSemantics s) => Value.UInt((ushort)s);
}

/// <summary>
/// Shared encoding of the slot unions: `{0: discriminant}` for a unit
/// variant, `{0: discriminant, 1: payload}` for a variant with one field.
/// </summary>
internal static class SlotUnion
{
    internal static Value Unit(ushort discriminant) => Value.Map(new List<KeyValuePair<Value, Value>>
    {
        new(Value.UInt(0), Value.UInt(discriminant)),
    });

    internal static Value WithField(ushort discriminant, Value field) => Value.Map(new List<KeyValuePair<Value, Value>>
    {
        new(Value.UInt(0), Value.UInt(discriminant)),
        new(Value.UInt(1), field),
    });
}

/// <summary>Initial slot content before the first SlotContent arrives.</summary>
public abstract class SlotDefault
{
    public static SlotDefault Empty { get; } = new Unit(0);
    public static SlotDefault Loading { get; } = new Unit(1);

    public static SlotDefault Static(Component fragment) => new StaticFragment(fragment);

    public abstract Value ToValue();

    private sealed class Unit : SlotDefault
    {
        private readonly ushort _discriminant;

        internal Unit(ushort discriminant)
        {
            _discriminant = discriminant;
        }

        public override Value ToValue() => SlotUnion.Unit(_discriminant);
    }

    private sealed class StaticFragment : SlotDefault
    {
        private readonly Component _fragment;

        internal StaticFragment(Component fragment)
        {
            _fragment = fragment;
        }

        public override Value ToValue() => SlotUnion.WithField(2, _fragment.ToValue());
    }
}

/// <summary>Cache lifecycle policy for slot content.</summary>
public abstract class CachePolicy
{
    public static CachePolicy None { get; } = new Unit(0);
    public static CachePolicy OnNavigateBack { get; } = new Unit(1);

    public static CachePolicy TtlSeconds(uint seconds) => new Ttl(seconds);

    public abstract Value ToValue();

    private sealed class Unit : CachePolicy
    {
        private readonly ushort _discriminant;

        internal Unit(ushort discriminant)
        {
            _discriminant = discriminant;
        }

        public override Value ToValue() => SlotUnion.Unit(_discriminant);
    }

    private sealed class Ttl : CachePolicy
    {
        private readonly uint _seconds;

        internal Ttl(uint seconds)
        {
            _seconds = seconds;
        }

        public override Value ToValue() => SlotUnion.WithField(2, Value.UInt(_seconds));
    }
}

/// <summary>Visibility policy of a slot.</summary>
public abstract class SlotVisibility
{
    public static SlotVisibility Always { get; } = new Unit(0);
    public static SlotVisibility Hidden { get; } = new Unit(1);

    public static SlotVisibility Conditional(StatePath path) => new Cond(path);

    public abstract Value ToValue();

    private sealed class Unit : SlotVisibility
    {
        private readonly ushort _discriminant;

        internal Unit(ushort discriminant)
        {
            _discriminant = discriminant;
        }

        public override Value ToValue() => SlotUnion.Unit(_discriminant);
    }

    private sealed class Cond : SlotVisibility
    {
        private readonly StatePath _path;

        internal Cond(StatePath path)
        {
            _path = path;
        }

        public override Value ToValue() => SlotUnion.WithField(2, _path.ToValue());
    }
}

/// <summary>Who fills a slot; on the wire the uint of `wire-numbers.lock`.</summary>
public enum SlotOwner : ushort
{
    Server = 0,
    Client = 1,
}

/// <summary>Per-slot declaration inside a PanelShell.</summary>
public sealed class SlotDecl
{
    public string Id { get; set; } = "";
    public SlotSemantics Semantics { get; set; } = SlotSemantics.MainContent;
    public SlotDefault DefaultState { get; set; } = SlotDefault.Empty;
    public CachePolicy CachePolicy { get; set; } = CachePolicy.None;
    public SlotVisibility Visibility { get; set; } = SlotVisibility.Always;
    public uint? MaxPayloadBytes { get; set; }

    /// <summary>Key 6: who fills the slot; omitted when null (server).</summary>
    public SlotOwner? Owner { get; set; }

    public Value ToValue()
    {
        var entries = new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.Text(Id)),
            new(Value.UInt(1), Semantics.ToWire()),
            new(Value.UInt(2), DefaultState.ToValue()),
            new(Value.UInt(3), CachePolicy.ToValue()),
            new(Value.UInt(4), Visibility.ToValue()),
        };
        if (MaxPayloadBytes != null)
        {
            entries.Add(new(Value.UInt(5), Value.UInt(MaxPayloadBytes.Value)));
        }
        if (Owner != null)
        {
            entries.Add(new(Value.UInt(6), Value.UInt((ushort)Owner.Value)));
        }
        return Value.Map(entries);
    }
}

/// <summary>(path, value) tuple used by initial_state / state_overlay / snapshots.</summary>
public sealed class StateEntry
{
    public StatePath Path { get; set; } = new();
    public Value Value { get; set; } = Value.Null();

    public StateEntry()
    {
    }

    public StateEntry(StatePath path, Value value)
    {
        Path = path;
        Value = value;
    }

    public Value ToValue() => Components.Value.Map(new List<KeyValuePair<Value, Value>>
    {
        new(Components.Value.UInt(0), Path.ToValue()),
        new(Components.Value.UInt(1), Value),
    });
}

// -----------------------------------------------------------------------------
// Panel / slot / state messages (addon → host)
// -----------------------------------------------------------------------------

/// <summary>`PanelShell` (0x0102) - layout + slot declarations for a panel.</summary>
public sealed class PanelShell : IUiPayload
{
    public string AddonId { get; set; } = "";
    public string PanelId { get; set; } = "";
    public ulong PanelEpoch { get; set; }
    public Component Layout { get; set; } = null!;
    public List<SlotDecl> Slots { get; set; } = new();
    public List<StateEntry> InitialState { get; set; } = new();

    /// <summary>
    /// Raw CBOR command values (spec Command union, §6.5) executed by the
    /// renderer right after first paint. Values are encoded verbatim.
    /// </summary>
    public List<Value> InitialCommands { get; set; } = new();

    /// <summary>Key 7: defaults and persisted paths of the client-owned `__ui` root.</summary>
    public UiDecl? Ui { get; set; }

    /// <summary>Key 8: per-item component trees (§10.5); omitted when empty.</summary>
    public List<TemplateDecl> Templates { get; set; } = new();

    /// <summary>Key 9: collections the client keeps for this panel (§6.9); omitted when empty.</summary>
    public List<CollectionDecl> Collections { get; set; } = new();

    /// <summary>
    /// Key 10: text table for `BindRef` i18n references (§10.6). Core fills
    /// it from the addon package for the client's locale and overrides
    /// whatever the addon sent.
    /// </summary>
    public I18nTable? I18n { get; set; }

    /// <summary>Key 11: keyboard shortcuts of the panel (§10.8); omitted when empty.</summary>
    public List<ShortcutDecl> Shortcuts { get; set; } = new();

    /// <summary>
    /// Key 12: what the panel adds to the dashboard's command palette while
    /// it is open (§10.10); omitted when null.
    /// </summary>
    public PaletteDecl? Palette { get; set; }

    public UiTag Tag => UiTag.PanelShell;

    // Keys 7-12 are written only when set, so a shell without them keeps
    // its pre-N2 bytes (spec PanelShell skip_if / Option).
    public Value BodyToValue()
    {
        var entries = new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.Text(AddonId)),
            new(Value.UInt(1), Value.Text(PanelId)),
            new(Value.UInt(2), Value.UInt(PanelEpoch)),
            new(Value.UInt(3), Layout.ToValue()),
            new(Value.UInt(4), Value.Array(Slots.ConvertAll(s => s.ToValue()))),
            new(Value.UInt(5), Value.Array(InitialState.ConvertAll(s => s.ToValue()))),
            new(Value.UInt(6), Value.Array(InitialCommands)),
        };
        if (Ui != null)
        {
            entries.Add(new(Value.UInt(7), Ui.ToValue()));
        }
        if (Templates.Count > 0)
        {
            entries.Add(new(Value.UInt(8), Value.Array(Templates.ConvertAll(t => t.ToValue()))));
        }
        if (Collections.Count > 0)
        {
            entries.Add(new(Value.UInt(9), Value.Array(Collections.ConvertAll(c => c.ToValue()))));
        }
        if (I18n != null)
        {
            entries.Add(new(Value.UInt(10), I18n.ToValue()));
        }
        if (Shortcuts.Count > 0)
        {
            entries.Add(new(Value.UInt(11), Value.Array(Shortcuts.ConvertAll(s => s.ToValue()))));
        }
        if (Palette != null)
        {
            entries.Add(new(Value.UInt(12), Palette.ToValue()));
        }
        return Value.Map(entries);
    }
}

/// <summary>
/// `UiDecl` (PanelShell key 7): initial values of `__ui` paths and the
/// `__ui` paths the client persists across sessions. Every path must start
/// with `__ui` (see <see cref="StatePath.Ui"/>); at most 64 of each. Every
/// persisted path needs its <see cref="PersistShape"/> at the same index in
/// <see cref="PersistShapes"/>: Core refuses a shell with an unshaped path.
/// </summary>
public sealed class UiDecl
{
    public List<StateEntry> Defaults { get; set; } = new();
    public List<StatePath> Persist { get; set; } = new();

    /// <summary>Key 2: the shape of each `Persist` path, in the same order; always on the wire.</summary>
    public List<PersistShape> PersistShapes { get; set; } = new();

    public Value ToValue()
    {
        var entries = new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.Array(Defaults.ConvertAll(e => e.ToValue()))),
            new(Value.UInt(1), Value.Array(Persist.ConvertAll(p => p.ToValue()))),
            new(Value.UInt(2), Value.Array(PersistShapes.ConvertAll(p => p.ToValue()))),
        };
        return Value.Map(entries);
    }
}

/// <summary>
/// What a persisted `__ui` value may be (spec `PersistShape`, discriminants
/// pinned in `wire-numbers.lock`): the client stores a value only when it
/// matches, so no persisted path can hold free text.
/// </summary>
public abstract class PersistShape
{
    public static PersistShape Bool { get; } = new Unit(0);

    /// <summary>An integer in [min, max], both within +-2^53.</summary>
    public static PersistShape Int(long min, long max) => new Fields(1, Value.Int(min), Value.Int(max));

    /// <summary>One of the listed strings (at most 64, each at most 64 bytes).</summary>
    public static PersistShape Enum(params string[] values) =>
        new Fields(2, Value.Array(new List<string>(values).ConvertAll(Value.Text)));

    /// <summary>An identifier: `prefix_` + 32 hex digits (optionally `_` + 8 hex + `_` + 16 hex), as Notes ids.</summary>
    public static PersistShape Id { get; } = new Unit(3);

    public static PersistShape List(ushort maxLen, PersistShape element) =>
        new Fields(4, Value.UInt(maxLen), element.ToValue());

    public static PersistShape Records(ushort maxLen, params PersistField[] fields) =>
        new Fields(5, Value.UInt(maxLen), FieldsValue(fields));

    public static PersistShape Record(params PersistField[] fields) => new Fields(6, FieldsValue(fields));

    public static PersistShape OneOf(params PersistShape[] shapes) =>
        new Fields(7, Value.Array(new List<PersistShape>(shapes).ConvertAll(s => s.ToValue())));

    public abstract Value ToValue();

    private static Value FieldsValue(PersistField[] fields) =>
        Value.Array(new List<PersistField>(fields).ConvertAll(f => f.ToValue()));

    private sealed class Unit : PersistShape
    {
        private readonly ushort _discriminant;

        internal Unit(ushort discriminant)
        {
            _discriminant = discriminant;
        }

        public override Value ToValue() => SlotUnion.Unit(_discriminant);
    }

    private sealed class Fields : PersistShape
    {
        private readonly ushort _discriminant;
        private readonly Value[] _fields;

        internal Fields(ushort discriminant, params Value[] fields)
        {
            _discriminant = discriminant;
            _fields = fields;
        }

        public override Value ToValue()
        {
            var entries = new List<KeyValuePair<Value, Value>>
            {
                new(Value.UInt(0), Value.UInt(_discriminant)),
            };
            for (var i = 0; i < _fields.Length; i++)
            {
                entries.Add(new(Value.UInt((ulong)(i + 1)), _fields[i]));
            }
            return Value.Map(entries);
        }
    }
}

/// <summary>One named field of a `Record` / `Records` persist shape.</summary>
public sealed class PersistField
{
    public string Key { get; set; } = "";
    public PersistShape Shape { get; set; } = PersistShape.Bool;
    public bool Optional { get; set; }

    public Value ToValue() => Value.Map(new List<KeyValuePair<Value, Value>>
    {
        new(Value.UInt(0), Value.Text(Key)),
        new(Value.UInt(1), Shape.ToValue()),
        new(Value.UInt(2), Value.Bool(Optional)),
    });
}

/// <summary>
/// `TemplateDecl` (PanelShell key 8): a component tree instantiated per item.
/// Inside it, paths starting with `__item` (see <see cref="StatePath.Item"/>)
/// read the rendered item. At most 64 per panel.
/// </summary>
public sealed class TemplateDecl
{
    public string Id { get; set; } = "";
    public Component Root { get; set; } = null!;

    public Value ToValue() => Value.Map(new List<KeyValuePair<Value, Value>>
    {
        new(Value.UInt(0), Value.Text(Id)),
        new(Value.UInt(1), Root.ToValue()),
    });
}

/// <summary>
/// `I18nTable` (PanelShell key 10): texts of one locale keyed by the i18n
/// key. A text uses `{name}` and plural forms `{name|one|few|many}`. The map
/// is written in canonical key order whatever the insertion order.
/// </summary>
public sealed class I18nTable
{
    public string Locale { get; set; } = "";
    public Dictionary<string, string> Texts { get; set; } = new();

    public Value ToValue()
    {
        var texts = new List<KeyValuePair<Value, Value>>(Texts.Count);
        foreach (var (key, text) in Texts)
        {
            texts.Add(new(Value.Text(key), Value.Text(text)));
        }
        return Value.Map(new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.Text(Locale)),
            new(Value.UInt(1), Value.Map(texts)),
        });
    }
}

/// <summary>
/// `ShortcutDecl` (PanelShell key 11): `chord` is "[Mod+][Alt+][Shift+]key"
/// (`Mod` = Ctrl on Windows/Linux, Cmd on macOS); the key is one letter or
/// digit or a named key such as `Enter`, `Escape`, `ArrowUp` or `Backslash`
/// (written by name, never as `\`). The client runs `Handler` as if a
/// component had emitted it. At most 32 per panel.
/// </summary>
public sealed class ShortcutDecl
{
    public string Chord { get; set; } = "";
    public Handler Handler { get; set; } = null!;

    /// <summary>
    /// The chord also fires with focus in an editable field (e.g. Escape
    /// leaving a focus mode from a Textarea). Only a `Mod` chord or one
    /// ending with Escape or F1-F12 may set it (`ShortcutDecl::validate`).
    /// Key 2, written only when true.
    /// </summary>
    public bool InEditable { get; set; }

    public Value ToValue()
    {
        var entries = new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.Text(Chord)),
            new(Value.UInt(1), Handler.ToValue()),
        };
        if (InEditable)
        {
            entries.Add(new(Value.UInt(2), Value.Bool(true)));
        }
        return Value.Map(entries);
    }
}

/// <summary>`SlotContent` (0x0110) - replaces a slot's fragment.</summary>
public sealed class SlotContent : IUiPayload
{
    public string AddonId { get; set; } = "";
    public string PanelId { get; set; } = "";
    public ulong PanelEpoch { get; set; }
    public string SlotId { get; set; } = "";
    public Component Fragment { get; set; } = null!;
    public List<StateEntry>? StateOverlay { get; set; }

    public UiTag Tag => UiTag.SlotContent;

    public Value BodyToValue()
    {
        var entries = new List<KeyValuePair<Value, Value>>
        {
            new(Value.UInt(0), Value.Text(AddonId)),
            new(Value.UInt(1), Value.Text(PanelId)),
            new(Value.UInt(2), Value.UInt(PanelEpoch)),
            new(Value.UInt(3), Value.Text(SlotId)),
            new(Value.UInt(4), Fragment.ToValue()),
        };
        if (StateOverlay != null)
        {
            entries.Add(new(Value.UInt(5),
                Value.Array(StateOverlay.ConvertAll(s => s.ToValue()))));
        }
        return Value.Map(entries);
    }
}

/// <summary>Shared shape of SlotClear/SlotShow/SlotHide (0x0111–0x0113).</summary>
public abstract class SlotRef : IUiPayload
{
    public string AddonId { get; set; } = "";
    public string PanelId { get; set; } = "";
    public ulong PanelEpoch { get; set; }
    public string SlotId { get; set; } = "";

    public abstract UiTag Tag { get; }

    public Value BodyToValue() => Value.Map(new List<KeyValuePair<Value, Value>>
    {
        new(Value.UInt(0), Value.Text(AddonId)),
        new(Value.UInt(1), Value.Text(PanelId)),
        new(Value.UInt(2), Value.UInt(PanelEpoch)),
        new(Value.UInt(3), Value.Text(SlotId)),
    });
}

public sealed class SlotClear : SlotRef
{
    public override UiTag Tag => UiTag.SlotClear;
}

public sealed class SlotShow : SlotRef
{
    public override UiTag Tag => UiTag.SlotShow;
}

public sealed class SlotHide : SlotRef
{
    public override UiTag Tag => UiTag.SlotHide;
}

/// <summary>`StateSnapshot` (0x0120) - full state for a panel.</summary>
public sealed class StateSnapshot : IUiPayload
{
    public string AddonId { get; set; } = "";
    public string PanelId { get; set; } = "";
    public ulong PanelEpoch { get; set; }
    public ulong StateRevision { get; set; }

    /// <summary>MUST be sorted by canonical encoded StatePath bytes (§6.4).</summary>
    public List<StateEntry> Entries { get; set; } = new();

    public bool Truncated { get; set; }

    public UiTag Tag => UiTag.StateSnapshot;

    public Value BodyToValue() => Value.Map(new List<KeyValuePair<Value, Value>>
    {
        new(Value.UInt(0), Value.Text(AddonId)),
        new(Value.UInt(1), Value.Text(PanelId)),
        new(Value.UInt(2), Value.UInt(PanelEpoch)),
        new(Value.UInt(3), Value.UInt(StateRevision)),
        new(Value.UInt(4), Value.Array(Entries.ConvertAll(e => e.ToValue()))),
        new(Value.UInt(5), Value.Bool(Truncated)),
    });
}

/// <summary>`StatePatch` (0x0121) - incremental state mutations.</summary>
public sealed class StatePatch : IUiPayload
{
    public string AddonId { get; set; } = "";
    public string PanelId { get; set; } = "";
    public ulong PanelEpoch { get; set; }
    public ulong BaseRevision { get; set; }
    public ulong NewRevision { get; set; }
    public List<PatchOp> Ops { get; set; } = new();

    public UiTag Tag => UiTag.StatePatch;

    public Value BodyToValue() => Value.Map(new List<KeyValuePair<Value, Value>>
    {
        new(Value.UInt(0), Value.Text(AddonId)),
        new(Value.UInt(1), Value.Text(PanelId)),
        new(Value.UInt(2), Value.UInt(PanelEpoch)),
        new(Value.UInt(3), Value.UInt(BaseRevision)),
        new(Value.UInt(4), Value.UInt(NewRevision)),
        new(Value.UInt(5), Value.Array(Ops.ConvertAll(o => o.ToValue()))),
    });
}

/// <summary>`StateReset` (0x0122) - drop all state, restart at new_revision.</summary>
public sealed class StateReset : IUiPayload
{
    public string AddonId { get; set; } = "";
    public string PanelId { get; set; } = "";
    public ulong PanelEpoch { get; set; }
    public ulong NewRevision { get; set; }

    public UiTag Tag => UiTag.StateReset;

    public Value BodyToValue() => Value.Map(new List<KeyValuePair<Value, Value>>
    {
        new(Value.UInt(0), Value.Text(AddonId)),
        new(Value.UInt(1), Value.Text(PanelId)),
        new(Value.UInt(2), Value.UInt(PanelEpoch)),
        new(Value.UInt(3), Value.UInt(NewRevision)),
    });
}
