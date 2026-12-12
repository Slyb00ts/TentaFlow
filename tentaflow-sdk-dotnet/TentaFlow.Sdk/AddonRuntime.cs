// ===== File: AddonRuntime.cs - lifecycle dispatch + wasm exports =====
// The host (tentaflow-core DotnetAdapter) calls `_initialize` first (runs all
// module initializers, including the addon's registration), then the
// `tentaflow_*` exports below. Buffer ownership follows the Rust addon ABI:
// the host allocates guest memory through the exported `alloc`/`dealloc`.
// `on_request` reads a CBOR ToolRequest and answers one CBOR Value; `on_event`
// reads a CBOR EventDelivery (tentaflow-sdk-spec/src/protocol/export.rs).

#nullable enable

using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
using TentaFlow.Sdk.Cbor;
using TentaFlow.Sdk.Components;

namespace TentaFlow.Sdk;

/// <summary>Addon lifecycle contract. Override only what the addon needs.</summary>
public abstract class AddonBase
{
    /// <summary>Called once after instance start. Throw to fail startup.</summary>
    public virtual void OnStart()
    {
    }

    public virtual void OnStop()
    {
    }

    /// <summary>
    /// Tool / panel-action / flow-block dispatch. Panel actions arrive with
    /// tool = "ui.&lt;panel&gt;.&lt;action&gt;", flow blocks with
    /// tool = "block.&lt;type&gt;" and the flow envelope as params. Returns
    /// the reply (any CBOR value; a JSON consumer such as the LLM needs one
    /// with a JSON form).
    /// </summary>
    public virtual Value OnRequest(ToolRequest request) =>
        Value.MapOf(("ok", Value.Bool(false)), ("error", Value.Text("addon does not handle requests")));

    /// <summary>Event bus delivery for subscribed event types.</summary>
    public virtual void OnEvent(EventDelivery delivery)
    {
    }

    /// <summary>Service-mode tick with the host timestamp (ms since epoch).</summary>
    public virtual void OnTick(long timestampMs)
    {
    }

    /// <summary>
    /// Panel open with the host-assigned epoch. Render the PanelShell here -
    /// never in OnStart - so the shell carries the epoch the host expects.
    /// `context` is the browser's `PanelOpenContext` (Core-set user id and
    /// epoch, locale, collection cursors) or null when the open came from no
    /// browser or the bytes did not decode. With a cursor for a collection
    /// the addon may answer with a `CollectionDelta` from that seq instead of
    /// a reset.
    /// </summary>
    public virtual void OnPanelOpen(string panelId, ulong epoch, PanelOpenContext? context)
    {
    }
}

/// <summary>
/// Input of `on_request` (wire: ToolRequest {0: tool, 1: params map,
/// 2: user_id, 3?: idempotency_key}).
/// </summary>
public sealed class ToolRequest
{
    public string Tool { get; init; } = "";

    /// <summary>Text-keyed map of the call's params.</summary>
    public Value Params { get; init; } = Value.EmptyMap();

    /// <summary>User the call acts for; "system" for a call with no principal.</summary>
    public string UserId { get; init; } = "";

    /// <summary>Set only for a process-driven call: one id per dispatch.</summary>
    public string? IdempotencyKey { get; init; }

    /// <summary>The param named `name`, or null when the call has none.</summary>
    public Value? Param(string name)
    {
        foreach (var (key, value) in Params.AsMap)
        {
            if (key.Kind == Value.ValueKind.Text && key.AsText == name)
            {
                return value;
            }
        }
        return null;
    }

    /// <summary>Decodes the export input. Unknown keys are skipped.</summary>
    public static ToolRequest Decode(byte[] cbor)
    {
        var map = DecodeMap(cbor, "ToolRequest");
        string tool = "", userId = "";
        string? key = null;
        Value? parameters = null;
        foreach (var (k, v) in map)
        {
            switch (k.AsUInt)
            {
                case 0: tool = v.AsText; break;
                case 1:
                    parameters = v.Kind == Value.ValueKind.Map
                        ? v
                        : throw new FormatException("ToolRequest: params is not a map");
                    break;
                case 2: userId = v.AsText; break;
                case 3: key = v.AsText; break;
            }
        }
        return new ToolRequest
        {
            Tool = tool,
            Params = parameters ?? Value.EmptyMap(),
            UserId = userId,
            IdempotencyKey = key,
        };
    }

    internal static List<KeyValuePair<Value, Value>> DecodeMap(byte[] cbor, string what)
    {
        var reader = new CborReader(cbor);
        var map = Value.Decode(reader);
        if (!reader.AtEnd)
        {
            throw new FormatException($"{what}: trailing bytes");
        }
        return map.AsMap;
    }
}

/// <summary>
/// Input of `on_event` (wire: EventDelivery {0: event_type, 1: payload,
/// 2?: source_addon, 3?: source_user, 4: timestamp_ms}).
/// </summary>
public sealed class EventDelivery
{
    public string EventType { get; init; } = "";
    public Value Payload { get; init; } = Value.Null();

    /// <summary>Publishing addon; null for a system event.</summary>
    public string? SourceAddon { get; init; }

    /// <summary>User who caused the event; null when none did.</summary>
    public string? SourceUser { get; init; }

    /// <summary>Unix time of the publish, in milliseconds.</summary>
    public long TimestampMs { get; init; }

    /// <summary>Decodes the export input. Unknown keys are skipped.</summary>
    public static EventDelivery Decode(byte[] cbor)
    {
        var map = ToolRequest.DecodeMap(cbor, "EventDelivery");
        string eventType = "";
        string? sourceAddon = null, sourceUser = null;
        Value payload = Value.Null();
        long timestamp = 0;
        foreach (var (k, v) in map)
        {
            switch (k.AsUInt)
            {
                case 0: eventType = v.AsText; break;
                case 1: payload = v; break;
                case 2: sourceAddon = v.AsText; break;
                case 3: sourceUser = v.AsText; break;
                case 4: timestamp = v.AsInt; break;
            }
        }
        return new EventDelivery
        {
            EventType = eventType,
            Payload = payload,
            SourceAddon = sourceAddon,
            SourceUser = sourceUser,
            TimestampMs = timestamp,
        };
    }
}

/// <summary>Registration point wiring a user addon into the wasm exports.</summary>
public static class AddonRuntime
{
    private static AddonBase? _addon;

    /// <summary>
    /// Registers the addon instance. Call from a [ModuleInitializer] in the
    /// addon assembly; NativeAOT runs module initializers during `_initialize`,
    /// before any lifecycle export fires.
    /// </summary>
    public static void Register(AddonBase addon)
    {
        _addon = addon;
    }

    internal static AddonBase Current =>
        _addon ?? throw new InvalidOperationException(
            "no addon registered - call AddonRuntime.Register from a module initializer");

    internal static bool HasAddon => _addon != null;
}

internal static unsafe class Exports
{
    private static string ReadUtf8(int ptr, int len)
    {
        if (ptr == 0 || len <= 0)
        {
            return "";
        }
        return Encoding.UTF8.GetString((byte*)ptr, len);
    }

    private static byte[] ReadBytes(int ptr, int len) =>
        ptr == 0 || len <= 0 ? System.Array.Empty<byte>() : new ReadOnlySpan<byte>((void*)ptr, len).ToArray();

    /// <summary>`on_request` result code: the reply did not fit, its length is at out_len_ptr.</summary>
    internal const int OutputBufferTooSmall = 3;

    /// <summary>
    /// Writes the CBOR reply and its length (i32 LE) to out_len_ptr. Returns
    /// 0, or <see cref="OutputBufferTooSmall"/> when it does not fit: Core
    /// then retries with a buffer of the length written (up to 8 MiB).
    /// </summary>
    private static int WriteResponse(Value reply, int outPtr, int outCap, int outLenPtr)
    {
        var bytes = reply.ToCborBytes();
        *(int*)outLenPtr = bytes.Length;
        if (bytes.Length > outCap)
        {
            return OutputBufferTooSmall;
        }
        new ReadOnlySpan<byte>(bytes).CopyTo(new Span<byte>((void*)outPtr, outCap));
        return 0;
    }

    /// <summary>
    /// Wire revision this SDK encodes. Core calls it after <c>_initialize</c>
    /// and refuses to start a module that returns another value.
    /// </summary>
    [UnmanagedCallersOnly(EntryPoint = "tentaflow_wire_rev")]
    internal static int WireRev() => TentaFlow.Sdk.Components.AddonWire.Rev;

    [UnmanagedCallersOnly(EntryPoint = "alloc")]
    internal static int Alloc(int size)
    {
        if (size < 0)
        {
            return -1;
        }
        return (int)NativeMemory.Alloc((nuint)Math.Max(size, 1));
    }

    [UnmanagedCallersOnly(EntryPoint = "dealloc")]
    internal static void Dealloc(int ptr, int size)
    {
        _ = size;
        if (ptr != 0)
        {
            NativeMemory.Free((void*)ptr);
        }
    }

    [UnmanagedCallersOnly(EntryPoint = "tentaflow_on_start")]
    internal static int OnStart()
    {
        try
        {
            if (!AddonRuntime.HasAddon)
            {
                return 1;
            }
            AddonRuntime.Current.OnStart();
            return 0;
        }
        catch (Exception e)
        {
            SafeLogError($"on_start failed: {e}");
            return 1;
        }
    }

    [UnmanagedCallersOnly(EntryPoint = "tentaflow_on_stop")]
    internal static int OnStop()
    {
        try
        {
            AddonRuntime.Current.OnStop();
            return 0;
        }
        catch (Exception e)
        {
            SafeLogError($"on_stop failed: {e}");
            return 1;
        }
    }

    [UnmanagedCallersOnly(EntryPoint = "tentaflow_on_request")]
    internal static int OnRequest(int inPtr, int inLen, int outPtr, int outCap, int outLenPtr)
    {
        try
        {
            var request = ToolRequest.Decode(ReadBytes(inPtr, inLen));
            return WriteResponse(AddonRuntime.Current.OnRequest(request), outPtr, outCap, outLenPtr);
        }
        catch (Exception e)
        {
            SafeLogError($"on_request failed: {e}");
            try
            {
                return WriteResponse(
                    Value.MapOf(("ok", Value.Bool(false)), ("error", Value.Text("unhandled addon exception"))),
                    outPtr, outCap, outLenPtr);
            }
            catch
            {
                return LegacyAbi.ErrOperation;
            }
        }
    }

    [UnmanagedCallersOnly(EntryPoint = "tentaflow_on_event")]
    internal static int OnEvent(int ptr, int len)
    {
        try
        {
            AddonRuntime.Current.OnEvent(EventDelivery.Decode(ReadBytes(ptr, len)));
            return 0;
        }
        catch (Exception e)
        {
            SafeLogError($"on_event failed: {e}");
            return 1;
        }
    }

    [UnmanagedCallersOnly(EntryPoint = "tentaflow_on_tick")]
    internal static int OnTick(long timestampMs)
    {
        try
        {
            AddonRuntime.Current.OnTick(timestampMs);
            return 0;
        }
        catch (Exception e)
        {
            SafeLogError($"on_tick failed: {e}");
            return 1;
        }
    }

    /// <summary>
    /// Decodes the panel-open context the host passed. Empty bytes mean the
    /// host sent none (`ctx_len == 0`); malformed bytes throw, and the export
    /// turns that into a null context so the panel still opens.
    /// </summary>
    internal static PanelOpenContext? DecodePanelOpenContext(ReadOnlySpan<byte> ctx) =>
        ctx.IsEmpty ? null : PanelOpenContext.Decode(ctx.ToArray());

    // Five-argument form: Core picks the export by signature and passes the
    // canonical CBOR `PanelOpenContext` after the epoch.
    [UnmanagedCallersOnly(EntryPoint = "tentaflow_on_panel_open")]
    internal static int OnPanelOpen(int panelIdPtr, int panelIdLen, long epoch, int ctxPtr, int ctxLen)
    {
        try
        {
            PanelOpenContext? context = null;
            if (ctxPtr != 0 && ctxLen > 0)
            {
                try
                {
                    context = DecodePanelOpenContext(new ReadOnlySpan<byte>((void*)ctxPtr, ctxLen));
                }
                catch (Exception e)
                {
                    // A context the addon cannot read must not keep the panel
                    // closed; the addon then answers as for a fresh client.
                    SafeLogWarn($"on_panel_open: context ignored, decode failed: {e.Message}");
                }
            }
            AddonRuntime.Current.OnPanelOpen(ReadUtf8(panelIdPtr, panelIdLen), (ulong)epoch, context);
            return 0;
        }
        catch (Exception e)
        {
            SafeLogError($"on_panel_open failed: {e}");
            return 1;
        }
    }

    private static void SafeLogWarn(string message)
    {
        try
        {
            Log.Warn(message);
        }
        catch
        {
            // Logging must never break the open itself.
        }
    }

    private static void SafeLogError(string message)
    {
        try
        {
            Log.Error(message);
        }
        catch
        {
            // Logging must never mask the original failure path.
        }
    }
}
