// ===== File: Ui/UiClient.cs - ui_render_cbor / ui_stream_cancel_v1 / ui_notify wrappers =====
// Sends canonical-CBOR UI payloads (PanelShell, SlotContent, StatePatch,
// CollectionDelta, ...) to the host, which validates and forwards them to
// connected sessions.

#nullable enable

using System.Collections.Generic;
using TentaFlow.Sdk.Components;

namespace TentaFlow.Sdk;

public static class Ui
{
    /// <summary>
    /// Param Core sets to true on every completion action it runs (a bound
    /// stream's or a job's onComplete).
    /// </summary>
    public const string HostCompletionParam = "__host_completion";

    /// <summary>
    /// Whether a UI action call is a completion Core ran, not a browser call.
    /// Core drops every "__" key (except the "__ui" view state) from the
    /// params a browser sends, so only Core can set
    /// <see cref="HostCompletionParam"/>, and it refuses a browser call of an
    /// onComplete id while its job or stream is live. A handler that trusts
    /// `text`, `status` or `result` checks this first, in case the panel ever
    /// declared the same id as an action.
    /// </summary>
    public static bool IsHostCompletion(Value parameters)
    {
        if (parameters.Kind != Value.ValueKind.Map)
        {
            return false;
        }
        foreach (var (key, marker) in parameters.AsMap)
        {
            if (key.Kind == Value.ValueKind.Text && key.AsText == HostCompletionParam)
            {
                return marker.Kind == Value.ValueKind.Bool && marker.AsBool;
            }
        }
        return false;
    }

    /// <summary>
    /// Last complete server collection cursor of the calling panel. It may
    /// come from PanelOpen and can only bound a read, never grant access.
    /// </summary>
    public static unsafe ulong? CollectionCursor(string collectionId)
    {
        var bytes = System.Text.Encoding.UTF8.GetBytes(collectionId);
        ulong seq = 0;
        int rc;
        fixed (byte* p = bytes)
        {
            rc = HostImports.UiCollectionCursor((int)p, bytes.Length, (int)(&seq));
        }
        return (AbiError)rc switch
        {
            AbiError.Ok => seq,
            AbiError.NotFound => null,
            _ => throw new HostCallException("ui_collection_cursor", rc),
        };
    }

    /// <summary>Sends one UI payload; throws on host rejection.</summary>
    public static unsafe void Render(IUiPayload payload)
    {
        var bytes = UiPayloadEncoder.Encode(payload);
        int rc;
        fixed (byte* p = bytes)
        {
            rc = HostImports.UiRenderCbor((int)p, bytes.Length);
        }
        if (rc != 0)
        {
            throw new HostCallException("ui_render_cbor", rc);
        }
    }

    /// <summary>
    /// Sends one collection update split by <see cref="CollectionDelta.Chunk"/>
    /// (each delta within 960 KiB and 4096 items) and returns the collection's
    /// new seq, `baseSeq` + number of deltas, for the addon to keep as its
    /// cursor. A rejected delta throws; the deltas sent before it stay applied.
    /// </summary>
    public static ulong RenderCollection(
        string addonId,
        string panelId,
        ulong panelEpoch,
        string collectionId,
        ulong baseSeq,
        IReadOnlyList<Value> upserts,
        IReadOnlyList<string> removes,
        bool reset)
    {
        var chunks = CollectionDelta.Chunk(
            addonId, panelId, panelEpoch, collectionId, baseSeq, upserts, removes, reset);
        foreach (var chunk in chunks)
        {
            Render(chunk);
        }
        return chunks[^1].Seq;
    }

    /// <summary>
    /// Ends the stream Core writes into `textPath` of the calling panel (see
    /// <see cref="LlmStream.BindToPanel"/>). Core sends nothing more for it;
    /// the caller sets the panel state it wants. Returns false when no
    /// binding writes there.
    /// </summary>
    public static unsafe bool CancelStream(StatePath textPath)
    {
        var w = new Cbor.CborWriter(64);
        w.WriteMapHeader(1);
        w.WriteUInt(0);
        textPath.ToValue().Encode(w);
        var input = w.ToArray();
        int rc;
        fixed (byte* p = input)
        {
            rc = HostImports.UiStreamCancelV1((int)p, input.Length);
        }
        if (rc == (int)AbiError.StreamNotFound)
        {
            return false;
        }
        if (rc != 0)
        {
            throw new HostCallException("ui_stream_cancel_v1", rc);
        }
        return true;
    }

    /// <summary>Shows a toast notification. Requires the "notifications" permission.</summary>
    public static unsafe void Notify(string title, string body, NotifyLevel level = NotifyLevel.Info)
    {
        var t = HostCalls.Utf8(title);
        var b = HostCalls.Utf8(body);
        int rc;
        fixed (byte* tp = t)
        fixed (byte* bp = b)
        {
            rc = HostImports.UiNotify((int)tp, t.Length, (int)bp, b.Length, (int)level);
        }
        if (rc != 0)
        {
            throw new HostCallException("ui_notify", rc);
        }
    }
}

/// <summary>Level of a toast (Rust `NotifyLevel`, passed as its number).</summary>
public enum NotifyLevel
{
    Info = 0,
    Success = 1,
    Warning = 2,
    Error = 3,
}
