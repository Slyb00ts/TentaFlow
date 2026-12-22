// ===== File: Host.cs - high-level wrappers over the "tentaflow" host functions =====
// Public addon-facing API: logging, storage, shared state, secrets, config,
// HTTP, LLM, events, users, flows, background jobs, services and tool
// registration. SQL lives in Sql.cs.
// Host-function payloads are CBOR, written and read by hand (no reflection -
// NativeAOT safe).

#nullable enable

using System;
using System.Collections.Generic;
using System.IO;
using TentaFlow.Sdk.Cbor;
using TentaFlow.Sdk.Components;

namespace TentaFlow.Sdk;

// -----------------------------------------------------------------------------
// Log
// -----------------------------------------------------------------------------

public static class Log
{
    public static void Info(string message) => Send(HostImports.LogInfo, message);

    public static void Warn(string message) => Send(HostImports.LogWarn, message);

    public static void Error(string message) => Send(HostImports.LogError, message);

    private static unsafe void Send(Func<int, int, int> fn, string message)
    {
        var bytes = HostCalls.Utf8(message);
        fixed (byte* p = bytes)
        {
            fn(bytes.Length == 0 ? 0 : (int)p, bytes.Length);
        }
    }
}

// -----------------------------------------------------------------------------
// Storage (sandboxed key/value)
// -----------------------------------------------------------------------------

public static class Storage
{
    /// <summary>Reads a value; returns null when the key does not exist.</summary>
    public static string? Get(string key)
    {
        var result = HostCalls.CallInOut(HostImports.StorageGet, HostCalls.Utf8(key));
        if (result.Code == LegacyAbi.ErrNotFound)
        {
            return null;
        }
        if (result.Code != 0)
        {
            throw new HostCallException("storage_get", result.Code);
        }
        return HostCalls.Utf8(result.Data);
    }

    public static unsafe void Set(string key, string value)
    {
        var k = HostCalls.Utf8(key);
        var v = HostCalls.Utf8(value);
        int rc;
        fixed (byte* kp = k)
        fixed (byte* vp = v)
        {
            rc = HostImports.StorageSet(
                (int)kp, k.Length, v.Length == 0 ? 0 : (int)vp, v.Length);
        }
        if (rc != 0)
        {
            throw new HostCallException("storage_set", rc);
        }
    }

    /// <summary>Deletes a key; returns false when it was absent.</summary>
    public static unsafe bool Delete(string key)
    {
        var k = HostCalls.Utf8(key);
        int rc;
        fixed (byte* kp = k)
        {
            rc = HostImports.StorageDelete((int)kp, k.Length);
        }
        if (rc == LegacyAbi.ErrNotFound)
        {
            return false;
        }
        if (rc != 0)
        {
            throw new HostCallException("storage_delete", rc);
        }
        return true;
    }

    /// <summary>Lists keys under a prefix (null = all keys).</summary>
    public static List<string> List(string? prefix = null)
    {
        var input = prefix == null ? System.Array.Empty<byte>() : HostCalls.Utf8(prefix);
        var result = HostCalls.CallInOut(HostImports.StorageList, input);
        if (result.Code != 0)
        {
            throw new HostCallException("storage_list", result.Code);
        }
        return DecodeList(result.Data);
    }

    // Wire: CBOR StorageListOutput {0: [key...]}.
    internal static List<string> DecodeList(byte[] data)
    {
        var r = new CborReader(data);
        int n = r.ReadMapHeader();
        var keys = new List<string>();
        for (int i = 0; i < n; i++)
        {
            if (r.ReadUInt() == 0)
            {
                int count = r.ReadArrayHeader();
                for (int j = 0; j < count; j++)
                {
                    keys.Add(r.ReadText());
                }
            }
            else
            {
                Value.Decode(r);
            }
        }
        return keys;
    }
}

// -----------------------------------------------------------------------------
// Shared state (host-side AddonStateStore, per-addon scope)
// -----------------------------------------------------------------------------

public enum StateTier : byte
{
    /// <summary>RAM-only, never persisted.</summary>
    Ephemeral = 0,

    /// <summary>RAM-served and flushed to the backing store.</summary>
    Durable = 1,
}

public sealed class StateEntryMeta
{
    public string Key { get; init; } = "";
    public ulong Size { get; init; }
    public StateTier Tier { get; init; }
}

public sealed class StateListResult
{
    public List<StateEntryMeta> Entries { get; init; } = new();

    /// <summary>Host clipped the result - narrow the prefix to page further.</summary>
    public bool Truncated { get; init; }
}

public static class SharedState
{
    /// <summary>Reads a value; returns null when the key is absent.</summary>
    public static byte[]? Get(string key)
    {
        var result = HostCalls.CallInOut(HostImports.StateGetV1, HostCalls.Utf8(key));
        if (result.Code == (int)AbiError.NotFound)
        {
            return null;
        }
        if (result.Code != 0)
        {
            throw new HostCallException("state_get_v1", result.Code);
        }
        return result.Data;
    }

    /// <summary>
    /// Wire: CBOR map {0: key tstr, 1: value array&lt;u8&gt;, 2: tier u8}
    /// (minicbor derive encodes Vec&lt;u8&gt; as an array of small ints).
    /// </summary>
    internal static byte[] EncodeSetInput(string key, byte[] value, StateTier tier)
    {
        var w = new CborWriter(value.Length + key.Length + 16);
        w.WriteMapHeader(3);
        w.WriteUInt(0);
        w.WriteText(key);
        w.WriteUInt(1);
        w.WriteArrayHeader(value.Length);
        foreach (byte b in value)
        {
            w.WriteUInt(b);
        }
        w.WriteUInt(2);
        w.WriteUInt((byte)tier);
        return w.ToArray();
    }

    public static unsafe void Set(string key, byte[] value, StateTier tier)
    {
        var payload = EncodeSetInput(key, value, tier);
        int rc;
        fixed (byte* p = payload)
        {
            rc = HostImports.StateSetV1((int)p, payload.Length);
        }
        if (rc != 0)
        {
            throw new HostCallException("state_set_v1", rc);
        }
    }

    /// <summary>Removes a key; returns true when it existed.</summary>
    public static unsafe bool Delete(string key)
    {
        var k = HostCalls.Utf8(key);
        int rc;
        fixed (byte* kp = k)
        {
            rc = HostImports.StateDeleteV1((int)kp, k.Length);
        }
        return rc switch
        {
            1 => true,
            0 => false,
            _ => throw new HostCallException("state_delete_v1", rc),
        };
    }

    public static StateListResult List(string? prefix = null)
    {
        var input = prefix == null ? System.Array.Empty<byte>() : HostCalls.Utf8(prefix);
        var result = HostCalls.CallInOut(HostImports.StateListV1, input);
        if (result.Code != 0)
        {
            throw new HostCallException("state_list_v1", result.Code);
        }
        // Wire: CBOR map {0: entries array<{0: key, 1: size, 2: tier}>, 1: truncated}
        var r = new CborReader(result.Data);
        var list = new StateListResult();
        int mapLen = r.ReadMapHeader();
        var entries = new List<StateEntryMeta>();
        bool truncated = false;
        for (int i = 0; i < mapLen; i++)
        {
            ulong k = r.ReadUInt();
            switch (k)
            {
                case 0:
                    {
                        int n = r.ReadArrayHeader();
                        for (int j = 0; j < n; j++)
                        {
                            int em = r.ReadMapHeader();
                            string key = "";
                            ulong size = 0;
                            byte tier = 0;
                            for (int f = 0; f < em; f++)
                            {
                                ulong fk = r.ReadUInt();
                                switch (fk)
                                {
                                    case 0:
                                        key = r.ReadText();
                                        break;
                                    case 1:
                                        size = r.ReadUInt();
                                        break;
                                    case 2:
                                        tier = (byte)r.ReadUInt();
                                        break;
                                    default:
                                        Value.Decode(r);
                                        break;
                                }
                            }
                            entries.Add(new StateEntryMeta
                            {
                                Key = key,
                                Size = size,
                                Tier = tier == 1 ? StateTier.Durable : StateTier.Ephemeral,
                            });
                        }
                        break;
                    }
                case 1:
                    truncated = r.ReadBool();
                    break;
                default:
                    Value.Decode(r);
                    break;
            }
        }
        return new StateListResult { Entries = entries, Truncated = truncated };
    }
}

// -----------------------------------------------------------------------------
// Secrets + Config
// -----------------------------------------------------------------------------

public static class Secrets
{
    public static string? Get(string key)
    {
        var result = HostCalls.CallInOut(HostImports.SecretGet, HostCalls.Utf8(key));
        if (result.Code == LegacyAbi.ErrNotFound)
        {
            return null;
        }
        if (result.Code != 0)
        {
            throw new HostCallException("secret_get", result.Code);
        }
        return result.Data.Length == 0 ? null : HostCalls.Utf8(result.Data);
    }

    public static unsafe void Set(string key, string value)
    {
        var k = HostCalls.Utf8(key);
        var v = HostCalls.Utf8(value);
        int rc;
        fixed (byte* kp = k)
        fixed (byte* vp = v)
        {
            rc = HostImports.SecretSet(
                (int)kp, k.Length, v.Length == 0 ? 0 : (int)vp, v.Length);
        }
        if (rc != 0)
        {
            throw new HostCallException("secret_set", rc);
        }
    }
}

public static class Config
{
    /// <summary>Reads an install-time connection parameter; null when absent.</summary>
    public static string? Get(string key)
    {
        var result = HostCalls.CallInOut(HostImports.ConfigGetV1, HostCalls.Utf8(key));
        if (result.Code == (int)AbiError.NotFound
            || result.Code == LegacyAbi.ErrNotFound)
        {
            return null;
        }
        if (result.Code != 0)
        {
            throw new HostCallException("config_get_v1", result.Code);
        }
        return HostCalls.Utf8(result.Data);
    }
}

// -----------------------------------------------------------------------------
// HTTP
// -----------------------------------------------------------------------------

/// <summary>HTTP method; numbers are `HttpMethod` in tentaflow-sdk-spec wire-numbers.lock.</summary>
public enum HttpMethod
{
    Get = 0,
    Post = 1,
    Put = 2,
    Delete = 3,
    Patch = 4,
}

public sealed class HttpRequestSpec
{
    public HttpMethod Method { get; set; } = HttpMethod.Get;
    public string Url { get; set; } = "";
    public List<(string Name, string Value)> Headers { get; } = new();
    public byte[]? Body { get; set; }
    public uint? TimeoutMs { get; set; }
}

public sealed class HttpResponseSpec
{
    /// <summary>HTTP status; 0 when the request failed before a response (see Error).</summary>
    public int Status { get; init; }
    public List<(string Name, string Value)> Headers { get; init; } = new();
    public byte[] Body { get; init; } = System.Array.Empty<byte>();
    /// <summary>Transport failure text; null when a response arrived.</summary>
    public string? Error { get; init; }

    public string BodyText => System.Text.Encoding.UTF8.GetString(Body);
}

public static class Http
{
    public static HttpResponseSpec Get(string url) =>
        Send(new HttpRequestSpec { Method = HttpMethod.Get, Url = url });

    public static HttpResponseSpec Post(string url, string body, string contentType)
    {
        var req = new HttpRequestSpec
        {
            Method = HttpMethod.Post,
            Url = url,
            Body = HostCalls.Utf8(body),
        };
        req.Headers.Add(("Content-Type", contentType));
        return Send(req);
    }

    /// <summary>
    /// Sends one request. A transport failure is a response with Status 0 and
    /// Error; a refused permission or destination throws HostCallException.
    /// </summary>
    public static HttpResponseSpec Send(HttpRequestSpec request)
    {
        var result = HostCalls.CallOnce(
            HostImports.HttpRequest, EncodeRequest(request), HostCalls.HttpOutCap);
        if (result.Code != 0)
        {
            throw new HostCallException("http_request", result.Code);
        }
        return DecodeResponse(result.Data);
    }

    // Wire: CBOR HttpRequestInput {0: method, 1: url, 2: [[name, value]...],
    // 3: body?, 4: timeout_ms?} - absent options are omitted.
    internal static byte[] EncodeRequest(HttpRequestSpec request)
    {
        var w = new Cbor.CborWriter(256);
        w.WriteMapHeader(3 + (request.Body == null ? 0 : 1) + (request.TimeoutMs == null ? 0 : 1));
        w.WriteUInt(0);
        w.WriteUInt((ulong)request.Method);
        w.WriteUInt(1);
        w.WriteText(request.Url);
        w.WriteUInt(2);
        w.WriteArrayHeader(request.Headers.Count);
        foreach (var (name, value) in request.Headers)
        {
            w.WriteArrayHeader(2);
            w.WriteText(name);
            w.WriteText(value);
        }
        if (request.Body != null)
        {
            w.WriteUInt(3);
            w.WriteBytes(request.Body);
        }
        if (request.TimeoutMs != null)
        {
            w.WriteUInt(4);
            w.WriteUInt(request.TimeoutMs.Value);
        }
        return w.ToArray();
    }

    // Wire: CBOR HttpResponseOutput {0: status, 1: [[name, value]...], 2: body, 3: error?}.
    internal static HttpResponseSpec DecodeResponse(byte[] data)
    {
        var r = new Cbor.CborReader(data);
        int n = r.ReadMapHeader();
        int status = 0;
        var headers = new List<(string, string)>();
        byte[] body = System.Array.Empty<byte>();
        string? error = null;
        for (int i = 0; i < n; i++)
        {
            switch (r.ReadUInt())
            {
                case 0:
                    status = (int)r.ReadUInt();
                    break;
                case 1:
                    {
                        int m = r.ReadArrayHeader();
                        for (int j = 0; j < m; j++)
                        {
                            r.ReadArrayHeader();
                            headers.Add((r.ReadText(), r.ReadText()));
                        }
                        break;
                    }
                case 2:
                    body = r.ReadBytes();
                    break;
                case 3:
                    error = r.ReadText();
                    break;
                default:
                    Value.Decode(r);
                    break;
            }
        }
        return new HttpResponseSpec { Status = status, Headers = headers, Body = body, Error = error };
    }
}

// -----------------------------------------------------------------------------
// LLM
// -----------------------------------------------------------------------------

/// <summary>Numbers are `LlmTask` in tentaflow-sdk-spec wire-numbers.lock.</summary>
public enum LlmTask
{
    Chat = 0,
    Embedding = 1,
}

/// <summary>Numbers are `LlmFinishReason` in tentaflow-sdk-spec wire-numbers.lock.</summary>
public enum LlmFinishReason
{
    Stop = 0,
    Length = 1,
    ContentFilter = 2,
    ToolCalls = 3,
    Error = 4,
}

/// <summary>
/// Options of one LLM call (`LlmOptions` in protocol/inference.rs). A non-empty
/// System makes the request [system, user]; Reasoning "none"/"off" disables a
/// model's thinking block.
/// </summary>
public sealed class LlmOptions
{
    public LlmTask? Task { get; set; }
    public string? System { get; set; }
    public double? Temperature { get; set; }
    public uint? MaxTokens { get; set; }
    public double? TopP { get; set; }
    public string? Reasoning { get; set; }
    public uint? Dimensions { get; set; }
    public string? CollectionId { get; set; }
    public uint? TopK { get; set; }
}

public static class Llm
{
    /// <summary>Blocking generation. model and options are optional (host defaults).</summary>
    public static string Generate(string prompt, string? model = null, LlmOptions? options = null)
    {
        var input = EncodeGenerateInput(prompt, model, WithTask(options, null));
        return DecodeGenerateOutput(Call(input)).Text ?? "";
    }

    /// <summary>Embedding of `text` with `model` (or the default embedding route).</summary>
    public static float[] Embed(string text, string? model = null, uint? dimensions = null)
    {
        var options = new LlmOptions { Task = LlmTask.Embedding, Dimensions = dimensions };
        var input = EncodeGenerateInput(text, model, options);
        return DecodeGenerateOutput(Call(input)).Embedding
            ?? throw new HostCallException("llm_generate", (int)AbiError.Operation);
    }

    /// <summary>
    /// Starts a streamed generation; pull batches with <see cref="LlmStream.NextBatch"/>.
    /// At most 4 concurrent streams per addon; an idle stream is reaped after 60 s.
    /// </summary>
    public static unsafe LlmStream GenerateStream(
        string prompt, string? model = null, LlmOptions? options = null)
    {
        var input = EncodeGenerateInput(prompt, model, WithTask(options, null));
        int rc;
        fixed (byte* p = input)
        {
            rc = HostImports.LlmGenerateStreamStart((int)p, input.Length);
        }
        // stream_start returns callback_id (> 0) or a negated AbiError code.
        if (rc <= 0)
        {
            throw new HostCallException("llm_generate_stream_start", -rc);
        }
        return new LlmStream(rc);
    }

    private static byte[] Call(byte[] input)
    {
        var result = HostCalls.CallOnce(HostImports.LlmGenerate, input, HostCalls.LlmOutCap);
        if (result.Code != 0)
        {
            throw new HostCallException("llm_generate", result.Code);
        }
        return result.Data;
    }

    private static LlmOptions WithTask(LlmOptions? options, LlmTask? task)
    {
        var o = options ?? new LlmOptions();
        return new LlmOptions
        {
            Task = task,
            System = o.System,
            Temperature = o.Temperature,
            MaxTokens = o.MaxTokens,
            TopP = o.TopP,
            Reasoning = o.Reasoning,
            Dimensions = o.Dimensions,
            CollectionId = o.CollectionId,
            TopK = o.TopK,
        };
    }

    // Wire: CBOR LlmGenerateInput {0: prompt, 1: model?, 2: LlmOptions {0: task?,
    // 1: system?, 2: temperature?, 3: max_tokens?, 4: top_p?, 5: reasoning?,
    // 6: dimensions?, 7: collection_id?, 8: top_k?}} - absent options are omitted.
    internal static byte[] EncodeGenerateInput(string prompt, string? model, LlmOptions options)
    {
        var w = new Cbor.CborWriter(256 + prompt.Length);
        w.WriteMapHeader(model == null ? 2 : 3);
        w.WriteUInt(0);
        w.WriteText(prompt);
        if (model != null)
        {
            w.WriteUInt(1);
            w.WriteText(model);
        }
        w.WriteUInt(2);
        int count = (options.Task == null ? 0 : 1) + (options.System == null ? 0 : 1)
            + (options.Temperature == null ? 0 : 1) + (options.MaxTokens == null ? 0 : 1)
            + (options.TopP == null ? 0 : 1) + (options.Reasoning == null ? 0 : 1)
            + (options.Dimensions == null ? 0 : 1) + (options.CollectionId == null ? 0 : 1)
            + (options.TopK == null ? 0 : 1);
        w.WriteMapHeader(count);
        if (options.Task != null)
        {
            w.WriteUInt(0);
            w.WriteUInt((ulong)options.Task.Value);
        }
        if (options.System != null)
        {
            w.WriteUInt(1);
            w.WriteText(options.System);
        }
        if (options.Temperature != null)
        {
            w.WriteUInt(2);
            w.WriteFloat64(options.Temperature.Value);
        }
        if (options.MaxTokens != null)
        {
            w.WriteUInt(3);
            w.WriteUInt(options.MaxTokens.Value);
        }
        if (options.TopP != null)
        {
            w.WriteUInt(4);
            w.WriteFloat64(options.TopP.Value);
        }
        if (options.Reasoning != null)
        {
            w.WriteUInt(5);
            w.WriteText(options.Reasoning);
        }
        if (options.Dimensions != null)
        {
            w.WriteUInt(6);
            w.WriteUInt(options.Dimensions.Value);
        }
        if (options.CollectionId != null)
        {
            w.WriteUInt(7);
            w.WriteText(options.CollectionId);
        }
        if (options.TopK != null)
        {
            w.WriteUInt(8);
            w.WriteUInt(options.TopK.Value);
        }
        return w.ToArray();
    }

    // Wire: CBOR LlmGenerateOutput {0: text?, 1: embedding? (f32 array)}.
    internal static (string? Text, float[]? Embedding) DecodeGenerateOutput(byte[] data)
    {
        var r = new Cbor.CborReader(data);
        int n = r.ReadMapHeader();
        string? text = null;
        float[]? embedding = null;
        for (int i = 0; i < n; i++)
        {
            switch (r.ReadUInt())
            {
                case 0:
                    text = r.ReadText();
                    break;
                case 1:
                    {
                        int m = r.ReadArrayHeader();
                        embedding = new float[m];
                        for (int j = 0; j < m; j++)
                        {
                            embedding[j] = (float)r.ReadFloat();
                        }
                        break;
                    }
                default:
                    Value.Decode(r);
                    break;
            }
        }
        return (text, embedding);
    }
}

/// <summary>One batch of stream deltas returned by <see cref="LlmStream.NextBatch"/>.</summary>
public sealed class LlmStreamBatch
{
    /// <summary>Text deltas in generation order. Empty with Finished == false = timeout.</summary>
    public List<string> Chunks { get; init; } = new();

    /// <summary>Stream ended; the handle is invalid afterwards.</summary>
    public bool Finished { get; init; }

    /// <summary>Why the stream ended, on the final batch.</summary>
    public LlmFinishReason? FinishReason { get; init; }

    /// <summary>Generation error text (set when FinishReason == Error).</summary>
    public string? Error { get; init; }
}

/// <summary>
/// Pull-based LLM token stream over the CBOR batch ABI
/// (LlmStreamNextInput → LlmStreamNextOutput). Dropping the handle without
/// <see cref="Cancel"/> leaves the host to reap it after 60 s idle; Cancel frees
/// it immediately.
/// </summary>
public sealed class LlmStream
{
    private readonly int _callbackId;
    private bool _finished;

    internal LlmStream(int callbackId)
    {
        _callbackId = callbackId;
    }

    /// <summary>
    /// Pulls the next batch of deltas. `timeoutMs` bounds the wait for the FIRST
    /// delta of the batch (host-clamped to 30 s); everything already queued comes
    /// back in one batch. After Finished == true further calls throw StreamClosed.
    /// </summary>
    public LlmStreamBatch NextBatch(ulong timeoutMs = 5000)
    {
        if (_finished)
        {
            throw new HostCallException("llm_generate_stream_next", (int)AbiError.StreamClosed);
        }
        var w = new Cbor.CborWriter(32);
        w.WriteMapHeader(2);
        w.WriteUInt(0);
        w.WriteInt(_callbackId);
        w.WriteUInt(1);
        w.WriteUInt(timeoutMs);
        var input = w.ToArray();

        var result = HostCalls.CallInOut(HostImports.LlmGenerateStreamNext, input);
        if (result.Code != 0)
        {
            throw new HostCallException("llm_generate_stream_next", result.Code);
        }
        var batch = DecodeBatch(result.Data);
        if (batch.Finished)
        {
            _finished = true;
        }
        return batch;
    }

    /// <summary>
    /// Hands the stream to Core, which writes it into the calling panel's state
    /// until it ends: `textPath` holds the whole text so far, `flagPath` is true
    /// while streaming and false at the end. The action returns at once instead
    /// of pulling batches, and the stream leaves the 4-stream quota. Callable
    /// from any action of the panel, on any lane. `citationSources = n`
    /// removes [k] markers with k outside 1..n. The stream ends early when a
    /// newer call of the same latest/stream action starts (a serial one keeps
    /// it), another binding takes one of the paths,
    /// <see cref="Ui.CancelStream"/> is called, or the panel closes.
    /// `onComplete` names a host-only action: the panel must NOT declare it,
    /// and the id takes 1-128 ASCII letters, digits, '_', '-', '.' without a
    /// "__" prefix; either refusal makes the bind fail with Operation. Core
    /// runs it serially on the panel's lane with params `text` (the text the
    /// panel shows), `finish_reason`, `__panel_epoch` and
    /// `__host_completion` = true (<see cref="Ui.IsHostCompletion"/>): on its own end
    /// (stop | length | error | cap | stall | deadline), and with the partial
    /// text and "replaced" when another binding takes over the text path. The
    /// other early ends run nothing.
    /// </summary>
    public unsafe void BindToPanel(
        StatePath textPath, StatePath flagPath, uint? citationSources = null, string? onComplete = null)
    {
        if (_finished)
        {
            throw new HostCallException("ui_stream_bind_llm_v1", (int)AbiError.StreamClosed);
        }
        var input = EncodeBindInput(_callbackId, textPath, flagPath, citationSources, onComplete);
        int rc;
        fixed (byte* p = input)
        {
            rc = HostImports.UiStreamBindLlmV1((int)p, input.Length);
        }
        if (rc != 0)
        {
            throw new HostCallException("ui_stream_bind_llm_v1", rc);
        }
        // The host owns the stream now; this handle must not cancel it.
        _finished = true;
    }

    // Wire: CBOR UiStreamBindLlmInput {0: callback_id, 1: text_path,
    // 2: flag_path, 3: citation_sources?, 4: on_complete?} - absent options
    // are omitted.
    internal static byte[] EncodeBindInput(
        int callbackId, StatePath textPath, StatePath flagPath, uint? citationSources,
        string? onComplete)
    {
        var w = new Cbor.CborWriter(128);
        w.WriteMapHeader(3 + (citationSources == null ? 0 : 1) + (onComplete == null ? 0 : 1));
        w.WriteUInt(0);
        w.WriteInt(callbackId);
        w.WriteUInt(1);
        textPath.ToValue().Encode(w);
        w.WriteUInt(2);
        flagPath.ToValue().Encode(w);
        if (citationSources != null)
        {
            w.WriteUInt(3);
            w.WriteUInt(citationSources.Value);
        }
        if (onComplete != null)
        {
            w.WriteUInt(4);
            w.WriteText(onComplete);
        }
        return w.ToArray();
    }

    /// <summary>Cancels the stream and frees host resources immediately.</summary>
    public void Cancel()
    {
        if (_finished)
        {
            return;
        }
        _finished = true;
        int rc = HostImports.LlmGenerateStreamCancel(_callbackId);
        // StreamNotFound just means the host already reaped it - not an error.
        if (rc != 0 && rc != (int)AbiError.StreamNotFound)
        {
            throw new HostCallException("llm_generate_stream_cancel", rc);
        }
    }

    // Wire: CBOR LlmStreamNextOutput {0: chunks, 1: finished, 2: finish_reason?,
    // 3: error?}. minicbor omits `None` Option fields, but a re-encoder may emit
    // an explicit CBOR null - both mean "absent", so guard the Option fields.
    internal static LlmStreamBatch DecodeBatch(byte[] data)
    {
        var r = new Cbor.CborReader(data);
        int n = r.ReadMapHeader();
        var chunks = new List<string>();
        bool finished = false;
        LlmFinishReason? finishReason = null;
        string? error = null;
        for (int i = 0; i < n; i++)
        {
            ulong k = r.ReadUInt();
            switch (k)
            {
                case 0:
                    {
                        int m = r.ReadArrayHeader();
                        for (int j = 0; j < m; j++)
                        {
                            chunks.Add(r.ReadText());
                        }
                        break;
                    }
                case 1:
                    finished = r.ReadBool();
                    break;
                case 2:
                    finishReason = r.TryReadNull() ? null : (LlmFinishReason)r.ReadUInt();
                    break;
                case 3:
                    error = r.TryReadNull() ? null : r.ReadText();
                    break;
                default:
                    Value.Decode(r);
                    break;
            }
        }
        return new LlmStreamBatch
        {
            Chunks = chunks,
            Finished = finished,
            FinishReason = finishReason,
            Error = error,
        };
    }
}

// -----------------------------------------------------------------------------
// Bus (M3b, PLAN §6.4) - batch publish + handle-based consume over TentaBus.
//
// "nigdy per komunikat": `Bus.Publish` always takes a batch of records (up to
// 1000 / 8 MiB per call - the host's `PayloadKind::BusBatch`); consuming is a
// handle+batch pattern (open once via `Bus.ConsumeOpen`, drain repeated
// `NextBatch` calls, `Commit`, `Close`), mirroring `LlmStream`'s shape.
//
// Requires the addon manifest to declare "bus.publish" (for `Bus.Publish`)
// and/or "bus.subscribe" (for the consume quartet) - both fail-closed,
// per-topic checks the host re-verifies on every `NextBatch` call, not just
// at `ConsumeOpen`.
// -----------------------------------------------------------------------------

/// <summary>One record to publish via <see cref="Bus.Publish"/>. Header values
/// are raw bytes - a caller that wants a text header value encodes it itself.</summary>
public sealed class BusRecord
{
    public byte[]? Key { get; init; }
    public List<(string Name, byte[] Value)> Headers { get; init; } = new();
    public byte[] Payload { get; init; } = System.Array.Empty<byte>();
}

/// <summary>One record returned by <see cref="BusConsumer.NextBatch"/> - carries
/// the delivery metadata (`Topic`/`Partition`/`Offset`) needed to build the
/// offsets later passed to <see cref="BusConsumer.Commit"/>.</summary>
public sealed class BusConsumedRecord
{
    public string Topic { get; init; } = "";
    public uint Partition { get; init; }
    public ulong Offset { get; init; }
    public long TimestampMs { get; init; }
    public byte[]? Key { get; init; }
    public List<(string Name, byte[] Value)> Headers { get; init; } = new();
    public byte[] Payload { get; init; } = System.Array.Empty<byte>();
}

/// <summary>Batch returned by <see cref="BusConsumer.NextBatch"/>. An empty
/// `Records` list means the long-poll window elapsed with nothing new - a
/// normal, expected outcome, never an error; call `NextBatch` again.</summary>
public sealed class BusConsumeBatch
{
    public List<BusConsumedRecord> Records { get; init; } = new();
}

/// <summary>Full outcome of <see cref="Bus.PublishEx"/> - the fields of the
/// wire `BusPublishOutput` (SUM/tentabus/PLAN-F3.md §4.5), as a struct
/// instead of the bare <c>uint</c> <see cref="Bus.Publish"/> returns, now
/// that a batch can partially divert to `__dlq.&lt;topic&gt;` rather than
/// simply accepting or failing whole.</summary>
public sealed class BusPublishResult
{
    /// <summary>Records actually appended (summed across every partition touched).</summary>
    public uint Published { get; init; }

    /// <summary>Records diverted to `__dlq.&lt;topic&gt;` for failing schema
    /// validation under `validation = dlq` - `0` for a topic with no bound
    /// schema, or `validation` other than `dlq`. `0` by default so an OLDER
    /// host that never sends key 1 decodes as "no schema enforcement ran".</summary>
    public uint SchemaRejected { get; init; }

    /// <summary>Records that failed schema validation under
    /// `validation = dlq` and whose quarantine copy could not be written:
    /// neither published nor in the DLQ - lost. `0` from an older host that
    /// never sends key 2.</summary>
    public uint SchemaDropped { get; init; }
}

public static class Bus
{
    /// <summary>
    /// Publishes a batch of records to <paramref name="topic"/> in one call
    /// (up to 1000 records / 8 MiB total, enforced by the host).
    /// <paramref name="createIfMissing"/> mirrors the `bus_publish` flow
    /// node's own config field. Returns the number of records actually
    /// appended.
    ///
    /// Does not surface <see cref="BusPublishResult.SchemaRejected"/>
    /// (PLAN-F3 §4.5) - kept as a stable, narrow <c>uint</c> return for
    /// existing callers; use <see cref="PublishEx"/> for the full outcome
    /// including how many records a `dlq`-mode schema violation diverted.
    /// </summary>
    public static uint Publish(string topic, IReadOnlyList<BusRecord> records, bool createIfMissing = false, string? instanceId = null)
    {
        return PublishEx(topic, records, createIfMissing, instanceId).Published;
    }

    /// <summary>Same as <see cref="Publish"/>, but returns the full
    /// <see cref="BusPublishResult"/> (published count AND schema-rejected
    /// count) instead of just the published count.</summary>
    /// <param name="instanceId">TentaBus instance (`tentabus-&lt;8hex&gt;`)
    /// to publish into (plan-app-platform §3.4). `null` = the single enabled
    /// instance; the host answers an error naming the candidates when more
    /// than one is enabled and no instance is named.</param>
    public static BusPublishResult PublishEx(string topic, IReadOnlyList<BusRecord> records, bool createIfMissing = false, string? instanceId = null)
    {
        var w = EncodePublishInput(topic, records, createIfMissing, instanceId);
        var result = HostCalls.CallInOut(HostImports.BusPublishV1, w.WrittenSpan);
        if (result.Code != 0)
        {
            throw new HostCallException("bus_publish_v1", result.Code);
        }
        return DecodePublishOutput(result.Data);
    }

    // Wire: CBOR BusPublishInput {0: topic, 1: records, 2: create_if_missing?,
    // 3: instance_id?}. Keys 2 and 3 are each written only when the caller
    // set them - `#[cbor(default)]` on the Rust side decodes their absence
    // as `None`, so an OLDER host that never learns about key 3 still
    // decodes keys 0-2 exactly as before. Split out from `PublishEx` (rather
    // than inlined) so a unit test can inspect the emitted map header/keys
    // without a real host import behind `HostCalls.CallInOut`.
    internal static CborWriter EncodePublishInput(string topic, IReadOnlyList<BusRecord> records, bool createIfMissing, string? instanceId)
    {
        var w = new CborWriter(256 + records.Count * 64);
        int fieldCount = 2 + (createIfMissing ? 1 : 0) + (instanceId != null ? 1 : 0);
        w.WriteMapHeader(fieldCount);
        w.WriteUInt(0);
        w.WriteText(topic);
        w.WriteUInt(1);
        w.WriteArrayHeader(records.Count);
        foreach (var r in records)
        {
            int recordFieldCount = 2 + (r.Key != null ? 1 : 0);
            w.WriteMapHeader(recordFieldCount);
            if (r.Key != null)
            {
                w.WriteUInt(0);
                w.WriteBytes(r.Key);
            }
            w.WriteUInt(1);
            w.WriteArrayHeader(r.Headers.Count);
            foreach (var (name, value) in r.Headers)
            {
                w.WriteMapHeader(2);
                w.WriteUInt(0);
                w.WriteText(name);
                w.WriteUInt(1);
                w.WriteBytes(value);
            }
            w.WriteUInt(2);
            w.WriteBytes(r.Payload);
        }
        if (createIfMissing)
        {
            w.WriteUInt(2);
            w.WriteBool(true);
        }
        if (instanceId != null)
        {
            w.WriteUInt(3);
            w.WriteText(instanceId);
        }
        return w;
    }

    // Wire: CBOR BusPublishOutput {0: published, 1: schema_rejected,
    // 2: schema_dropped}. Keys 1 and 2 may be absent from an older host.
    // `schema_rejected` (key 1) is absent from a pre-F3 host's payload -
    // defaults to 0 below, same as `#[cbor(default)]` on the Rust side.
    // An unrecognized key (future field) is skipped via `Value.Decode`,
    // same forward-compatible discipline as every other key already here.
    internal static BusPublishResult DecodePublishOutput(byte[] data)
    {
        var r = new CborReader(data);
        int n = r.ReadMapHeader();
        uint published = 0;
        uint schemaRejected = 0;
        uint schemaDropped = 0;
        for (int i = 0; i < n; i++)
        {
            ulong k = r.ReadUInt();
            if (k == 0)
            {
                published = (uint)r.ReadUInt();
            }
            else if (k == 1)
            {
                schemaRejected = (uint)r.ReadUInt();
            }
            else if (k == 2)
            {
                schemaDropped = (uint)r.ReadUInt();
            }
            else
            {
                Value.Decode(r);
            }
        }
        return new BusPublishResult
        {
            Published = published,
            SchemaRejected = schemaRejected,
            SchemaDropped = schemaDropped,
        };
    }

    /// <summary>
    /// Opens a consume handle for <paramref name="group"/> across
    /// <paramref name="topics"/>. <paramref name="commitMode"/>:
    /// `"auto_after_success"` (the default when null) | `"explicit"` |
    /// `"at_most_once"` - same values the `bus_consume` flow node accepts.
    /// </summary>
    /// <param name="instanceId">TentaBus instance (`tentabus-&lt;8hex&gt;`)
    /// to open the consumer against (plan-app-platform §3.4). `null` = the
    /// single enabled instance; the host answers an error naming the
    /// candidates when more than one is enabled and no instance is named.</param>
    public static BusConsumer ConsumeOpen(IReadOnlyList<string> topics, string group, string? commitMode = null, string? instanceId = null)
    {
        var w = EncodeConsumeOpenInput(topics, group, commitMode, instanceId);
        var result = HostCalls.CallInOut(HostImports.BusConsumeOpenV1, w.WrittenSpan);
        if (result.Code != 0)
        {
            throw new HostCallException("bus_consume_open_v1", result.Code);
        }
        return new BusConsumer(DecodeConsumeOpenOutput(result.Data));
    }

    // Wire: CBOR BusConsumeOpenInput {0: topics, 1: group, 2: commit_mode?,
    // 3: instance_id?}. Same additive discipline as `EncodePublishInput`
    // above - keys 2 and 3 are each written only when set. Split out (rather
    // than inlined in `ConsumeOpen`) so a unit test can inspect the emitted
    // map header/keys without a real host import behind `HostCalls.CallInOut`.
    internal static CborWriter EncodeConsumeOpenInput(IReadOnlyList<string> topics, string group, string? commitMode, string? instanceId)
    {
        var w = new CborWriter(128);
        int fieldCount = 2 + (commitMode != null ? 1 : 0) + (instanceId != null ? 1 : 0);
        w.WriteMapHeader(fieldCount);
        w.WriteUInt(0);
        w.WriteArrayHeader(topics.Count);
        foreach (var t in topics)
        {
            w.WriteText(t);
        }
        w.WriteUInt(1);
        w.WriteText(group);
        if (commitMode != null)
        {
            w.WriteUInt(2);
            w.WriteText(commitMode);
        }
        if (instanceId != null)
        {
            w.WriteUInt(3);
            w.WriteText(instanceId);
        }
        return w;
    }

    // Wire: CBOR BusConsumeOpenOutput {0: consumer_id}.
    internal static string DecodeConsumeOpenOutput(byte[] data)
    {
        var r = new CborReader(data);
        int n = r.ReadMapHeader();
        string consumerId = "";
        for (int i = 0; i < n; i++)
        {
            ulong k = r.ReadUInt();
            if (k == 0)
            {
                consumerId = r.ReadText();
            }
            else
            {
                Value.Decode(r);
            }
        }
        return consumerId;
    }
}

/// <summary>
/// Handle-based bus consumer over the CBOR batch ABI
/// (`bus_consume_next/commit/close_v1`). The host force-closes an idle
/// handle after 300 s of inactivity - call <see cref="Close"/> explicitly
/// when done rather than relying on the reaper, which exists only to catch
/// a crashed addon.
/// </summary>
public sealed class BusConsumer
{
    private readonly string _consumerId;
    private bool _closed;

    internal BusConsumer(string consumerId)
    {
        _consumerId = consumerId;
    }

    /// <summary>
    /// Bounded-await poll for the next batch. `maxRecords` and `timeoutMs`
    /// are clamped by the host (1000 records, 5000 ms). The underlying
    /// `fetch` is byte-bounded, not record-bounded - the returned count can
    /// run over or under `maxRecords`; never assume an exact match.
    /// </summary>
    public BusConsumeBatch NextBatch(uint maxRecords = 1000, uint timeoutMs = 1000)
    {
        var w = new CborWriter(64);
        w.WriteMapHeader(3);
        w.WriteUInt(0);
        w.WriteText(_consumerId);
        w.WriteUInt(1);
        w.WriteUInt(maxRecords);
        w.WriteUInt(2);
        w.WriteUInt(timeoutMs);

        var result = HostCalls.CallOnce(
            HostImports.BusConsumeNextV1, w.WrittenSpan, HostCalls.BusBatchOutCap);
        if (result.Code != 0)
        {
            throw new HostCallException("bus_consume_next_v1", result.Code);
        }
        return DecodeNextBatch(result.Data);
    }

    // Wire: CBOR BusConsumeNextOutput {0: kind, 1: records}.
    internal static BusConsumeBatch DecodeNextBatch(byte[] data)
    {
        var r = new CborReader(data);
        int n = r.ReadMapHeader();
        var records = new List<BusConsumedRecord>();
        for (int i = 0; i < n; i++)
        {
            ulong k = r.ReadUInt();
            switch (k)
            {
                case 0:
                    // BusConsumeNextKind: 0 batch, 1 empty. records.Count already
                    // tells them apart; an unknown number is still refused.
                    if (r.ReadUInt() > 1)
                    {
                        throw new FormatException("unknown BusConsumeNextKind number");
                    }
                    break;
                case 1:
                    {
                        int m = r.ReadArrayHeader();
                        for (int j = 0; j < m; j++)
                        {
                            records.Add(DecodeRecord(r));
                        }
                        break;
                    }
                default:
                    Value.Decode(r);
                    break;
            }
        }
        return new BusConsumeBatch { Records = records };
    }

    internal static BusConsumedRecord DecodeRecord(CborReader r)
    {
        int n = r.ReadMapHeader();
        string topic = "";
        uint partition = 0;
        ulong offset = 0;
        long timestampMs = 0;
        byte[]? key = null;
        var headers = new List<(string, byte[])>();
        byte[] payload = System.Array.Empty<byte>();
        for (int i = 0; i < n; i++)
        {
            ulong k = r.ReadUInt();
            switch (k)
            {
                case 0: topic = r.ReadText(); break;
                case 1: partition = (uint)r.ReadUInt(); break;
                case 2: offset = r.ReadUInt(); break;
                case 3: timestampMs = r.ReadInt(); break;
                case 4: key = r.TryReadNull() ? null : r.ReadBytes(); break;
                case 5:
                    {
                        int hm = r.ReadArrayHeader();
                        for (int j = 0; j < hm; j++)
                        {
                            int fn = r.ReadMapHeader();
                            string name = "";
                            byte[] value = System.Array.Empty<byte>();
                            for (int f = 0; f < fn; f++)
                            {
                                ulong fk = r.ReadUInt();
                                if (fk == 0) name = r.ReadText();
                                else if (fk == 1) value = r.ReadBytes();
                                else Value.Decode(r);
                            }
                            headers.Add((name, value));
                        }
                        break;
                    }
                case 6: payload = r.ReadBytes(); break;
                default: Value.Decode(r); break;
            }
        }
        return new BusConsumedRecord
        {
            Topic = topic,
            Partition = partition,
            Offset = offset,
            TimestampMs = timestampMs,
            Key = key,
            Headers = headers,
            Payload = payload,
        };
    }

    /// <summary>
    /// Durably advances the committed offset for each `(topic, partition,
    /// offset)` triple. Required before <see cref="Close"/> under
    /// `commit_mode = "explicit"` - an unfetched-past offset is silently
    /// ignored, never rewound.
    /// </summary>
    public void Commit(IReadOnlyList<(string Topic, uint Partition, ulong Offset)> offsets)
    {
        var w = new CborWriter(64 + offsets.Count * 32);
        w.WriteMapHeader(2);
        w.WriteUInt(0);
        w.WriteText(_consumerId);
        w.WriteUInt(1);
        w.WriteArrayHeader(offsets.Count);
        foreach (var (topic, partition, offset) in offsets)
        {
            w.WriteMapHeader(3);
            w.WriteUInt(0);
            w.WriteText(topic);
            w.WriteUInt(1);
            w.WriteUInt(partition);
            w.WriteUInt(2);
            w.WriteUInt(offset);
        }

        var result = HostCalls.CallInOut(HostImports.BusConsumeCommitV1, w.WrittenSpan);
        if (result.Code != 0)
        {
            throw new HostCallException("bus_consume_commit_v1", result.Code);
        }
    }

    /// <summary>Drops the consumer handle. Subsequent `NextBatch`/`Commit`
    /// calls throw `NotFound`. Idempotent - a second `Close` is a no-op.</summary>
    public void Close()
    {
        if (_closed)
        {
            return;
        }
        _closed = true;
        var w = new CborWriter(48);
        w.WriteMapHeader(1);
        w.WriteUInt(0);
        w.WriteText(_consumerId);

        var result = HostCalls.CallInOut(HostImports.BusConsumeCloseV1, w.WrittenSpan);
        if (result.Code != 0 && result.Code != (int)AbiError.NotFound)
        {
            throw new HostCallException("bus_consume_close_v1", result.Code);
        }
    }
}

// -----------------------------------------------------------------------------
// STT (speech-to-text)
// -----------------------------------------------------------------------------

/// <summary>Optional transcription parameters for <see cref="Stt.Transcribe"/>.</summary>
public sealed class SttOptions
{
    /// <summary>Sample rate hint (informational, e.g. 16000).</summary>
    public uint? SampleRate { get; set; }

    /// <summary>STT model name; null = default local engine (whisper).</summary>
    public string? Model { get; set; }

    /// <summary>ISO-639-1 language code (e.g. "pl") to skip auto-detection.</summary>
    public string? Language { get; set; }

    /// <summary>Context prompt for the model.</summary>
    public string? Prompt { get; set; }
}

/// <summary>Result of <see cref="Stt.Transcribe"/>.</summary>
public sealed class SttResult
{
    public string Text { get; init; } = "";
    public string? DetectedLanguage { get; init; }
    public ulong? DurationMs { get; init; }
}

public static class Stt
{
    /// <summary>25 MiB - mirrors the host PayloadKind::AudioInline ceiling.</summary>
    private const int MaxAudioBytes = 25 * 1024 * 1024;

    /// <summary>
    /// Transcribes encoded audio (WAV/Opus/MP3, ≤ 25 MiB) through Core's STT path
    /// (same route as the flow-engine stt node). Requires the "stt" permission.
    /// Wire: CBOR SttTranscribeInput → SttTranscribeOutput.
    /// </summary>
    public static SttResult Transcribe(byte[] audio, string mime, SttOptions? options = null)
    {
        if (audio.Length == 0)
        {
            throw new HostCallException("stt_transcribe_v1", (int)AbiError.Operation);
        }
        if (audio.Length > MaxAudioBytes)
        {
            throw new HostCallException("stt_transcribe_v1", (int)AbiError.PayloadTooLarge);
        }
        options ??= new SttOptions();

        int fieldCount = 2
            + (options.SampleRate != null ? 1 : 0)
            + (options.Model != null ? 1 : 0)
            + (options.Language != null ? 1 : 0)
            + (options.Prompt != null ? 1 : 0);
        var w = new Cbor.CborWriter(audio.Length + 64);
        w.WriteMapHeader(fieldCount);
        w.WriteUInt(0);
        w.WriteBytes(audio);
        w.WriteUInt(1);
        w.WriteText(mime);
        if (options.SampleRate != null)
        {
            w.WriteUInt(2);
            w.WriteUInt(options.SampleRate.Value);
        }
        if (options.Model != null)
        {
            w.WriteUInt(3);
            w.WriteText(options.Model);
        }
        if (options.Language != null)
        {
            w.WriteUInt(4);
            w.WriteText(options.Language);
        }
        if (options.Prompt != null)
        {
            w.WriteUInt(5);
            w.WriteText(options.Prompt);
        }

        var result = HostCalls.CallOnce(
            HostImports.SttTranscribeV1, w.ToArray(), HostCalls.SttOutCap);
        if (result.Code != 0)
        {
            throw new HostCallException("stt_transcribe_v1", result.Code);
        }
        return DecodeOutput(result.Data);
    }

    // Wire: CBOR SttTranscribeOutput {0: text, 1: detected_language?,
    // 2: duration_ms?}. The two Option fields may be absent or an explicit null.
    internal static SttResult DecodeOutput(byte[] data)
    {
        var r = new Cbor.CborReader(data);
        int n = r.ReadMapHeader();
        string text = "";
        string? detected = null;
        ulong? durationMs = null;
        for (int i = 0; i < n; i++)
        {
            ulong k = r.ReadUInt();
            switch (k)
            {
                case 0: text = r.ReadText(); break;
                case 1: detected = r.TryReadNull() ? null : r.ReadText(); break;
                case 2: durationMs = r.TryReadNull() ? null : r.ReadUInt(); break;
                default: Value.Decode(r); break;
            }
        }
        return new SttResult
        {
            Text = text,
            DetectedLanguage = detected,
            DurationMs = durationMs,
        };
    }
}

// -----------------------------------------------------------------------------
// Document / blob store (per-instance file store)
// -----------------------------------------------------------------------------

public static class Documents
{
    /// <summary>256 KiB - matches the host document-store chunk size.</summary>
    private const int ChunkBytes = 256 * 1024;

    /// <summary>
    /// Reads a complete file from the per-instance document store by its
    /// `docRef` (as produced by an upload / AudioCapture emission), reassembling
    /// its chunks. Returns (bytes, mime). Requires the "document.read" permission.
    /// An absent doc surfaces as NotFound.
    /// </summary>
    public static unsafe (byte[] Bytes, string Mime) Get(string docId)
    {
        using var assembled = new MemoryStream();
        string mime = "";
        uint chunkIndex = 0;
        uint totalChunks = 1;
        int blobCap = ChunkBytes;
        do
        {
            var w = new Cbor.CborWriter(docId.Length + 16);
            w.WriteMapHeader(2);
            w.WriteUInt(0);
            w.WriteText(docId);
            w.WriteUInt(1);
            w.WriteUInt(chunkIndex);
            var input = w.ToArray();

            byte[] blobBuf = new byte[blobCap];
            byte[] metaBuf = new byte[HostCalls.DefaultOutCap];
            int metaLen = 0;
            int rc;
            fixed (byte* inP = input)
            fixed (byte* blobP = blobBuf)
            fixed (byte* metaP = metaBuf)
            {
                rc = HostImports.DocumentGetV1(
                    (int)inP, input.Length,
                    (int)blobP, blobBuf.Length,
                    (int)metaP, metaBuf.Length, (int)(&metaLen));
            }
            // Blob buffer too small: the host writes the required size to metaLen
            // and skips the copy; grow and retry the same chunk.
            if (rc == (int)AbiError.OutputBufferTooSmall && metaLen > blobCap)
            {
                blobCap = metaLen;
                continue;
            }
            if (rc != 0)
            {
                throw new HostCallException("document_get_v1", rc);
            }

            var meta = new Cbor.CborReader(new ReadOnlySpan<byte>(metaBuf, 0, metaLen).ToArray());
            int mn = meta.ReadMapHeader();
            uint chunkLen = 0;
            for (int i = 0; i < mn; i++)
            {
                ulong key = meta.ReadUInt();
                switch (key)
                {
                    case 0: totalChunks = (uint)meta.ReadUInt(); break;
                    case 1: chunkLen = (uint)meta.ReadUInt(); break;
                    case 2: mime = meta.ReadText(); break;
                    case 3: meta.ReadUInt(); break;
                    default: Value.Decode(meta); break;
                }
            }
            assembled.Write(blobBuf, 0, (int)chunkLen);
            chunkIndex++;
        }
        while (chunkIndex < totalChunks);

        return (assembled.ToArray(), mime);
    }
}

// -----------------------------------------------------------------------------
// Events
// -----------------------------------------------------------------------------

public static class Events
{
    /// <summary>
    /// Publishes an event. The payload is free-form but needs a JSON form
    /// (no byte strings, text map keys only): Core hands events on as JSON.
    /// </summary>
    public static unsafe void Publish(string eventType, Value payload)
    {
        var input = EncodePublishInput(eventType, payload);
        int rc;
        fixed (byte* p = input)
        {
            rc = HostImports.EventPublish((int)p, input.Length);
        }
        if (rc != 0)
        {
            throw new HostCallException("event_publish", rc);
        }
    }

    /// <summary>
    /// Subscribes to an event type; the host later calls the addon's
    /// tentaflow_on_event export on delivery. Returns the subscription id.
    /// </summary>
    public static unsafe long Subscribe(string eventType, Value? filter = null)
    {
        var input = EncodeSubscribeInput(eventType, filter);
        int rc;
        fixed (byte* p = input)
        {
            rc = HostImports.EventSubscribe((int)p, input.Length);
        }
        // A positive return is the subscription id, so errors come negated.
        if (rc < 0)
        {
            throw new HostCallException("event_subscribe", -rc);
        }
        return rc;
    }

    // Wire: CBOR EventPublishInput {0: event_type, 1: payload}.
    internal static byte[] EncodePublishInput(string eventType, Value payload)
    {
        var w = new CborWriter(64 + eventType.Length);
        w.WriteMapHeader(2);
        w.WriteUInt(0);
        w.WriteText(eventType);
        w.WriteUInt(1);
        payload.Encode(w);
        return w.ToArray();
    }

    // Wire: CBOR EventSubscribeInput {0: event_type, 1?: filter}; a null
    // filter is no filter, as Rust decodes an explicit null.
    internal static byte[] EncodeSubscribeInput(string eventType, Value? filter)
    {
        bool hasFilter = filter != null && filter.Kind != Value.ValueKind.Null;
        var w = new CborWriter(64 + eventType.Length);
        w.WriteMapHeader(hasFilter ? 2 : 1);
        w.WriteUInt(0);
        w.WriteText(eventType);
        if (hasFilter)
        {
            w.WriteUInt(1);
            filter!.Encode(w);
        }
        return w.ToArray();
    }
}

// -----------------------------------------------------------------------------
// Users
// -----------------------------------------------------------------------------

/// <summary>Who a call acts for (user_get_current).</summary>
public sealed class CurrentUser
{
    /// <summary>User id; null for a system call, which acts for no user.</summary>
    public string? Id { get; init; }
    public string Username { get; init; } = "";
    public string? DisplayName { get; init; }
    public string? Email { get; init; }
    /// <summary>Names of the user's groups.</summary>
    public List<string> Groups { get; init; } = new();
}

public static class Users
{
    /// <summary>Who the call acts for. Requires the "user_info" permission.</summary>
    public static CurrentUser GetCurrent()
    {
        var result = HostCalls.CallInOut(
            (inPtr, inLen, outPtr, outCap, outLenPtr) =>
                HostImports.UserGetCurrent(outPtr, outCap, outLenPtr),
            ReadOnlySpan<byte>.Empty);
        if (result.Code != 0)
        {
            throw new HostCallException("user_get_current", result.Code);
        }
        return DecodeCurrent(result.Data);
    }

    /// <summary>
    /// Whether the current user holds a permission (optionally on one
    /// resource). Permissions have no access levels. A system call holds all.
    /// </summary>
    public static unsafe bool CheckPermission(string permissionType, string? resource = null)
    {
        var pt = HostCalls.Utf8(permissionType);
        var rs = resource == null ? System.Array.Empty<byte>() : HostCalls.Utf8(resource);
        int rc;
        fixed (byte* pp = pt)
        fixed (byte* rp = rs)
        {
            rc = HostImports.UserCheckPermission(
                (int)pp, pt.Length, rs.Length == 0 ? 0 : (int)rp, rs.Length);
        }
        return rc == 0;
    }

    // Wire: UserInfoOutput {0: id?, 1: username, 2: display_name?, 3: email?,
    // 4: [group name]}.
    internal static CurrentUser DecodeCurrent(byte[] data)
    {
        var r = new CborReader(data);
        int n = r.ReadMapHeader();
        string? id = null, displayName = null, email = null;
        string username = "";
        var groups = new List<string>();
        for (int i = 0; i < n; i++)
        {
            switch (r.ReadUInt())
            {
                case 0: id = r.TryReadNull() ? null : r.ReadText(); break;
                case 1: username = r.ReadText(); break;
                case 2: displayName = r.TryReadNull() ? null : r.ReadText(); break;
                case 3: email = r.TryReadNull() ? null : r.ReadText(); break;
                case 4:
                    int count = r.ReadArrayHeader();
                    for (int g = 0; g < count; g++)
                    {
                        groups.Add(r.ReadText());
                    }
                    break;
                default: Value.Decode(r); break;
            }
        }
        return new CurrentUser
        {
            Id = id,
            Username = username,
            DisplayName = displayName,
            Email = email,
            Groups = groups,
        };
    }
}

// -----------------------------------------------------------------------------
// Directory (org users / groups / roles)
// -----------------------------------------------------------------------------

/// <summary>One active user of the caller's organization (directory_users_v1).</summary>
public sealed class DirectoryUser
{
    public string Id { get; init; } = "";
    public string Username { get; init; } = "";
    public string DisplayName { get; init; } = "";
    public string? Email { get; init; }
    /// <summary>Group IDs (user_groups.id) the user belongs to.</summary>
    public List<string> Groups { get; init; } = new();
    public bool IsActive { get; init; }
    /// <summary>Organization RBAC role (user | power_user | admin).</summary>
    public string Role { get; init; } = "";
}

/// <summary>One user group; MemberCount counts only active users of the caller's org.</summary>
public sealed class DirectoryGroup
{
    public string Id { get; init; } = "";
    public string Name { get; init; } = "";
    public string Description { get; init; } = "";
    public ulong MemberCount { get; init; }
}

/// <summary>One RBAC role (directory_roles_v1). Permission lists stay host-side.</summary>
public sealed class DirectoryRole
{
    public string RoleId { get; init; } = "";
    public string Name { get; init; } = "";
}

/// <summary>The caller's organization (directory_org_v1).</summary>
public sealed class DirectoryOrg
{
    public string OrgId { get; init; } = "";
    public string Name { get; init; } = "";
    public string Slug { get; init; } = "";
}

/// <summary>
/// Read-only directory of the caller org's users, groups, RBAC roles and the
/// org itself. Backs sharing UIs (pick a person / group / org). All calls
/// require the "directory.read" permission.
/// Wire: CBOR Directory*Output shapes from tentaflow-sdk-spec (output-only ABI).
/// </summary>
public static class Directory
{
    /// <summary>Active users of the caller's organization.</summary>
    public static List<DirectoryUser> Users()
    {
        var data = CallOutOnly(HostImports.DirectoryUsersV1, "directory_users_v1");
        return DecodeUsers(data);
    }

    /// <summary>User groups with member counts scoped to the caller's org.</summary>
    public static List<DirectoryGroup> Groups()
    {
        var data = CallOutOnly(HostImports.DirectoryGroupsV1, "directory_groups_v1");
        return DecodeGroups(data);
    }

    /// <summary>RBAC roles (role_id + name).</summary>
    public static List<DirectoryRole> Roles()
    {
        var data = CallOutOnly(HostImports.DirectoryRolesV1, "directory_roles_v1");
        return DecodeRoles(data);
    }

    /// <summary>The caller's organization (org_id, name, slug).</summary>
    public static DirectoryOrg Org()
    {
        var data = CallOutOnly(HostImports.DirectoryOrgV1, "directory_org_v1");
        return DecodeOrg(data);
    }

    private delegate int OutOnlyFn(int outPtr, int outCap, int outLenPtr);

    private static byte[] CallOutOnly(OutOnlyFn fn, string name)
    {
        var result = HostCalls.CallInOut(
            (inPtr, inLen, outPtr, outCap, outLenPtr) => fn(outPtr, outCap, outLenPtr),
            ReadOnlySpan<byte>.Empty);
        if (result.Code != 0)
        {
            throw new HostCallException(name, result.Code);
        }
        return result.Data;
    }

    // Wire: DirectoryUsersOutput {0: [DirectoryUserOut {0: id, 1: username,
    // 2: display_name, 3: email?, 4: [group_id], 5: is_active, 6: role}]}.
    internal static List<DirectoryUser> DecodeUsers(byte[] data)
    {
        var users = new List<DirectoryUser>();
        var r = new Cbor.CborReader(data);
        int outer = r.ReadMapHeader();
        for (int f = 0; f < outer; f++)
        {
            ulong key = r.ReadUInt();
            if (key != 0)
            {
                Value.Decode(r);
                continue;
            }
            int count = r.ReadArrayHeader();
            for (int i = 0; i < count; i++)
            {
                int n = r.ReadMapHeader();
                string id = "", username = "", displayName = "", role = "";
                string? email = null;
                var groups = new List<string>();
                bool isActive = false;
                for (int j = 0; j < n; j++)
                {
                    ulong k = r.ReadUInt();
                    switch (k)
                    {
                        case 0: id = r.ReadText(); break;
                        case 1: username = r.ReadText(); break;
                        case 2: displayName = r.ReadText(); break;
                        case 3: email = r.TryReadNull() ? null : r.ReadText(); break;
                        case 4:
                            int gc = r.ReadArrayHeader();
                            for (int g = 0; g < gc; g++)
                            {
                                groups.Add(r.ReadText());
                            }
                            break;
                        case 5: isActive = r.ReadBool(); break;
                        case 6: role = r.ReadText(); break;
                        default: Value.Decode(r); break;
                    }
                }
                users.Add(new DirectoryUser
                {
                    Id = id,
                    Username = username,
                    DisplayName = displayName,
                    Email = email,
                    Groups = groups,
                    IsActive = isActive,
                    Role = role,
                });
            }
        }
        return users;
    }

    // Wire: DirectoryGroupsOutput {0: [DirectoryGroupOut {0: id, 1: name,
    // 2: description, 3: member_count}]}.
    internal static List<DirectoryGroup> DecodeGroups(byte[] data)
    {
        var groups = new List<DirectoryGroup>();
        var r = new Cbor.CborReader(data);
        int outer = r.ReadMapHeader();
        for (int f = 0; f < outer; f++)
        {
            ulong key = r.ReadUInt();
            if (key != 0)
            {
                Value.Decode(r);
                continue;
            }
            int count = r.ReadArrayHeader();
            for (int i = 0; i < count; i++)
            {
                int n = r.ReadMapHeader();
                string id = "", name = "", description = "";
                ulong memberCount = 0;
                for (int j = 0; j < n; j++)
                {
                    ulong k = r.ReadUInt();
                    switch (k)
                    {
                        case 0: id = r.ReadText(); break;
                        case 1: name = r.ReadText(); break;
                        case 2: description = r.ReadText(); break;
                        case 3: memberCount = r.ReadUInt(); break;
                        default: Value.Decode(r); break;
                    }
                }
                groups.Add(new DirectoryGroup
                {
                    Id = id,
                    Name = name,
                    Description = description,
                    MemberCount = memberCount,
                });
            }
        }
        return groups;
    }

    // Wire: DirectoryRolesOutput {0: [DirectoryRoleOut {0: role_id, 1: name}]}.
    internal static List<DirectoryRole> DecodeRoles(byte[] data)
    {
        var roles = new List<DirectoryRole>();
        var r = new Cbor.CborReader(data);
        int outer = r.ReadMapHeader();
        for (int f = 0; f < outer; f++)
        {
            ulong key = r.ReadUInt();
            if (key != 0)
            {
                Value.Decode(r);
                continue;
            }
            int count = r.ReadArrayHeader();
            for (int i = 0; i < count; i++)
            {
                int n = r.ReadMapHeader();
                string roleId = "", name = "";
                for (int j = 0; j < n; j++)
                {
                    ulong k = r.ReadUInt();
                    switch (k)
                    {
                        case 0: roleId = r.ReadText(); break;
                        case 1: name = r.ReadText(); break;
                        default: Value.Decode(r); break;
                    }
                }
                roles.Add(new DirectoryRole { RoleId = roleId, Name = name });
            }
        }
        return roles;
    }

    // Wire: DirectoryOrgOutput {0: org_id, 1: name, 2: slug}.
    internal static DirectoryOrg DecodeOrg(byte[] data)
    {
        var r = new Cbor.CborReader(data);
        int n = r.ReadMapHeader();
        string orgId = "", name = "", slug = "";
        for (int i = 0; i < n; i++)
        {
            ulong k = r.ReadUInt();
            switch (k)
            {
                case 0: orgId = r.ReadText(); break;
                case 1: name = r.ReadText(); break;
                case 2: slug = r.ReadText(); break;
                default: Value.Decode(r); break;
            }
        }
        return new DirectoryOrg { OrgId = orgId, Name = name, Slug = slug };
    }
}

// -----------------------------------------------------------------------------
// Model aliases (readonly)
// -----------------------------------------------------------------------------

/// <summary>Numbers are `AliasStrategy` in tentaflow-sdk-spec wire-numbers.lock.</summary>
public enum AliasStrategy
{
    FirstAvailable = 0,
    RoundRobin = 1,
}

/// <summary>Numbers are `AliasGrantStatus` in tentaflow-sdk-spec wire-numbers.lock.</summary>
public enum AliasGrantStatus
{
    Pending = 0,
    Granted = 1,
    AutoGranted = 2,
    Denied = 3,
}

/// <summary>Numbers are `AliasVisibility` in tentaflow-sdk-spec wire-numbers.lock.</summary>
public enum AliasVisibility
{
    Private = 0,
    Restricted = 1,
    Public = 2,
}

/// <summary>
/// One alias/model this addon MAY consume - the result of the access-grant
/// system (its <c>[[uses_alias]]</c> declarations joined with the concrete
/// target model, methods, strategy, visibility and grant status). Mirrors the
/// spec <c>AvailableAlias</c>.
/// </summary>
public sealed class AvailableAlias
{
    /// <summary>Alias name the addon declared in <c>[[uses_alias]]</c>.</summary>
    public string AliasId { get; init; } = "";

    /// <summary>Concrete model the alias resolves to; null when it does not exist yet.</summary>
    public string? TargetModel { get; init; }

    /// <summary>Capabilities declared by the owner (chat/generate/transcribe/...).</summary>
    public List<string> Methods { get; init; } = new();

    /// <summary>Routing strategy of the alias; null when it does not exist yet.</summary>
    public AliasStrategy? Strategy { get; init; }

    public AliasGrantStatus GrantStatus { get; init; }

    /// <summary>Owner-set visibility; null when the alias does not exist yet.</summary>
    public AliasVisibility? Visibility { get; init; }

    /// <summary>Whether the resolved alias is active.</summary>
    public bool Active { get; init; }

    /// <summary>Whether the consumer declared the alias as required.</summary>
    public bool Required { get; init; }

    /// <summary>Whether the grant lets the addon call the alias.</summary>
    public bool IsUsable =>
        GrantStatus == AliasGrantStatus.Granted || GrantStatus == AliasGrantStatus.AutoGranted;
}

public static class Aliases
{
    /// <summary>
    /// Lists the aliases/models this addon may consume (its <c>[[uses_alias]]</c>
    /// grants with their resolved target, methods and grant status). Includes all
    /// statuses so a UI can show an honest state; the grant is still enforced
    /// when the alias is called. Requires the "alias.read" permission.
    /// </summary>
    public static List<AvailableAlias> ListAvailable()
    {
        var result = HostCalls.CallInOut(
            (inPtr, inLen, outPtr, outCap, outLenPtr) =>
                HostImports.AliasListAvailableV1(outPtr, outCap, outLenPtr),
            ReadOnlySpan<byte>.Empty);
        if (result.Code != 0)
        {
            throw new HostCallException("alias_list_available_v1", result.Code);
        }
        return DecodeAvailable(result.Data);
    }

    // Wire: AvailableAliasListOutput {0: [AvailableAlias {0: alias_id,
    // 1: target_model?, 2: [method], 3: strategy?, 4: grant_status,
    // 5: visibility?, 6: active, 7: required}]}.
    internal static List<AvailableAlias> DecodeAvailable(byte[] data)
    {
        var list = new List<AvailableAlias>();
        var r = new CborReader(data);
        int outer = r.ReadMapHeader();
        for (int f = 0; f < outer; f++)
        {
            if (r.ReadUInt() != 0)
            {
                Value.Decode(r);
                continue;
            }
            int count = r.ReadArrayHeader();
            for (int i = 0; i < count; i++)
            {
                list.Add(DecodeAvailableEntry(r));
            }
        }
        return list;
    }

    private static AvailableAlias DecodeAvailableEntry(CborReader r)
    {
        int n = r.ReadMapHeader();
        string aliasId = "";
        string? targetModel = null;
        var methods = new List<string>();
        AliasStrategy? strategy = null;
        var grantStatus = AliasGrantStatus.Pending;
        AliasVisibility? visibility = null;
        bool active = false, required = false;
        for (int j = 0; j < n; j++)
        {
            switch (r.ReadUInt())
            {
                case 0: aliasId = r.ReadText(); break;
                case 1: targetModel = r.TryReadNull() ? null : r.ReadText(); break;
                case 2:
                    int mc = r.ReadArrayHeader();
                    for (int m = 0; m < mc; m++)
                    {
                        methods.Add(r.ReadText());
                    }
                    break;
                case 3:
                    strategy = r.TryReadNull()
                        ? null
                        : (AliasStrategy)Known(r.ReadUInt(), 1, nameof(AliasStrategy));
                    break;
                case 4:
                    grantStatus =
                        (AliasGrantStatus)Known(r.ReadUInt(), 3, nameof(AliasGrantStatus));
                    break;
                case 5:
                    visibility = r.TryReadNull()
                        ? null
                        : (AliasVisibility)Known(r.ReadUInt(), 2, nameof(AliasVisibility));
                    break;
                case 6: active = r.ReadBool(); break;
                case 7: required = r.ReadBool(); break;
                default: Value.Decode(r); break;
            }
        }
        return new AvailableAlias
        {
            AliasId = aliasId,
            TargetModel = targetModel,
            Methods = methods,
            Strategy = strategy,
            GrantStatus = grantStatus,
            Visibility = visibility,
            Active = active,
            Required = required,
        };
    }

    // An unknown number is refused, as the Rust decoder refuses it: a newer
    // grant status must never read as an older one.
    private static int Known(ulong number, ulong max, string name) =>
        number <= max ? (int)number : throw new FormatException($"unknown {name} number {number}");
}

// -----------------------------------------------------------------------------
// Flows
// -----------------------------------------------------------------------------

/// <summary>Wire numbers of <c>FlowInvocationStatus</c>.</summary>
public enum FlowInvocationStatus : ushort
{
    Running = 0,
    Completed = 1,
    Failed = 2,
    Cancelled = 3,
}

public sealed class FlowInvocation
{
    public string InvocationId { get; init; } = "";
    public FlowInvocationStatus Status { get; init; }
    public string StartedAt { get; init; } = "";
    public string? FinishedAt { get; init; }
    public long OperatorsCompleted { get; init; }
    public long OperatorsTotal { get; init; }
    public string? Error { get; init; }
    /// <summary>The completed invocation's <c>{records: [...]}</c>.</summary>
    public Value? Result { get; init; }
}

public static class Flows
{
    /// <summary>
    /// Invokes an addon-declared flow template (requires flow.invoke).
    /// <paramref name="input"/> reaches every operator; null is an empty table.
    /// TOML has no null, byte string or integer above long.MaxValue, so the
    /// host refuses an input holding one.
    /// </summary>
    public static FlowInvocation Invoke(string flowId, Value? input = null, uint waitMs = 0) =>
        CallInvocation(HostImports.FlowInvokeV1, "flow_invoke_v1", EncodeInvokeInput(flowId, input, waitMs));

    // Wire: CBOR FlowInvokeInput {0: flow_id, 1: input?, 2: wait_ms}.
    internal static byte[] EncodeInvokeInput(string flowId, Value? input, uint waitMs)
    {
        var w = new CborWriter(128);
        w.WriteMapHeader(input != null ? 3 : 2);
        w.WriteUInt(0);
        w.WriteText(flowId);
        if (input != null)
        {
            w.WriteUInt(1);
            input.Encode(w);
        }
        w.WriteUInt(2);
        w.WriteUInt(waitMs);
        return w.ToArray();
    }

    public static FlowInvocation Status(string invocationId) =>
        CallInvocation(HostImports.FlowStatusV1, "flow_status_v1", IdInput(invocationId));

    /// <summary>Requests cooperative cancellation; true when accepted.</summary>
    public static bool Cancel(string invocationId)
    {
        var result = HostCalls.CallInOut(HostImports.FlowCancelV1, IdInput(invocationId));
        if (result.Code != 0)
        {
            throw new HostCallException("flow_cancel_v1", result.Code);
        }
        var r = new CborReader(result.Data);
        int n = r.ReadMapHeader();
        bool cancelled = false;
        for (int i = 0; i < n; i++)
        {
            ulong k = r.ReadUInt();
            if (k == 0)
            {
                cancelled = r.ReadBool();
            }
            else
            {
                Value.Decode(r);
            }
        }
        return cancelled;
    }

    private static byte[] IdInput(string invocationId)
    {
        var w = new CborWriter(64);
        w.WriteMapHeader(1);
        w.WriteUInt(0);
        w.WriteText(invocationId);
        return w.ToArray();
    }

    private static FlowInvocation CallInvocation(
        HostCalls.InOutFn fn, string name, byte[] input)
    {
        var result = HostCalls.CallInOut(fn, input);
        if (result.Code != 0)
        {
            throw new HostCallException(name, result.Code);
        }
        return DecodeInvocation(result.Data);
    }

    // Wire: CBOR FlowInvocationOutput {0: invocation_id, 1: status, 2: started_at,
    // 3: finished_at?, 4: operators_completed, 5: operators_total, 6: error?, 7: result?}.
    internal static FlowInvocation DecodeInvocation(byte[] data)
    {
        var r = new CborReader(data);
        int n = r.ReadMapHeader();
        string invocationId = "", startedAt = "";
        var status = FlowInvocationStatus.Running;
        string? finishedAt = null, error = null;
        Value? resultValue = null;
        long done = 0, total = 0;
        for (int i = 0; i < n; i++)
        {
            ulong k = r.ReadUInt();
            switch (k)
            {
                case 0: invocationId = r.ReadText(); break;
                case 1:
                    {
                        // A newer status must never read as an older one.
                        ulong number = r.ReadUInt();
                        status = number <= (ulong)FlowInvocationStatus.Cancelled
                            ? (FlowInvocationStatus)number
                            : throw new FormatException($"unknown FlowInvocationStatus number {number}");
                        break;
                    }
                case 2: startedAt = r.ReadText(); break;
                case 3: finishedAt = r.ReadText(); break;
                case 4: done = r.ReadInt(); break;
                case 5: total = r.ReadInt(); break;
                case 6: error = r.ReadText(); break;
                case 7: resultValue = Value.Decode(r); break;
                default: Value.Decode(r); break;
            }
        }
        return new FlowInvocation
        {
            InvocationId = invocationId,
            Status = status,
            StartedAt = startedAt,
            FinishedAt = finishedAt,
            OperatorsCompleted = done,
            OperatorsTotal = total,
            Error = error,
            Result = resultValue,
        };
    }
}

// -----------------------------------------------------------------------------
// Background jobs
// -----------------------------------------------------------------------------

/// <summary>State of the running job, as its own handler sees it.</summary>
public enum JobState
{
    Running,
    /// <summary><see cref="Jobs.Cancel"/> was called: stop at the next step.</summary>
    Cancelled,
    /// <summary>The job ran past its 10 min deadline: stop at the next step.</summary>
    TimedOut,
}

public static class Jobs
{
    /// <summary>Param under which the host gives a job handler its own id.</summary>
    public const string JobIdParam = "__job_id";

    /// <summary>
    /// Starts a background job from a UI action (or panel open / completion
    /// action) and returns its id at once. Core calls the addon's tool
    /// `job.&lt;name&gt;` with the params plus `__job_id`, as the user whose
    /// action started it (same permissions), on a pooled worker outside the
    /// panel's lane: the action returns within its 2 s, the job may run up to
    /// 10 min. `name` takes 1-128 ASCII letters, digits, '_', '-', '.' without
    /// a "__" prefix; `parameters` (null = no params) is a text-keyed map with
    /// a JSON form, without "__" keys, at most 1 MiB encoded. `onComplete` names a host-only action of the calling panel (the
    /// panel must NOT declare it): Core runs it serially on the panel's lane
    /// when the job ends on its own, with `job_id`, `status` (ok | error |
    /// timed_out), `result` (the handler's JSON on ok, else null), `error` (on
    /// error), `__panel_epoch` and `__host_completion` = true
    /// (<see cref="Ui.IsHostCompletion"/>); a cancelled job runs nothing. The job's UI
    /// messages reach only the panel instance that started it. Closing the
    /// panel does not cancel the job: it runs on, its UI calls fail with
    /// Operation and its completion is not run. A node restart loses queued
    /// and running jobs. Caps: 1 running job per user and 2 per addon, 8
    /// queued per user and 32 per addon; beyond them QuotaExceeded.
    /// </summary>
    public static string Start(string name, Value? parameters = null, string? onComplete = null)
    {
        var result = HostCalls.CallInOut(
            HostImports.JobStartV1,
            EncodeStartInput(name, parameters ?? Value.EmptyMap(), onComplete));
        if (result.Code != 0)
        {
            throw new HostCallException("job_start_v1", result.Code);
        }
        var r = new CborReader(result.Data);
        int n = r.ReadMapHeader();
        string jobId = "";
        for (int i = 0; i < n; i++)
        {
            ulong k = r.ReadUInt();
            if (k == 0)
            {
                jobId = r.ReadText();
            }
            else
            {
                Value.Decode(r);
            }
        }
        return jobId;
    }

    /// <summary>
    /// Cancels a job this user started in this addon. A queued job never runs;
    /// a running one sees <see cref="JobState.Cancelled"/> from
    /// <see cref="State"/>, its UI messages are refused and its completion is
    /// not run. Throws NotFound for an unknown or ended job and for a job of
    /// another user or addon.
    /// </summary>
    public static unsafe void Cancel(string jobId)
    {
        var input = EncodeCancelInput(jobId);
        int rc;
        fixed (byte* p = input)
        {
            rc = HostImports.JobCancelV1((int)p, input.Length);
        }
        if (rc != 0)
        {
            throw new HostCallException("job_cancel_v1", rc);
        }
    }

    /// <summary>
    /// State of the job the calling handler runs; a long handler checks it
    /// between steps. Throws Operation outside a job handler.
    /// </summary>
    public static JobState State()
    {
        int rc = HostImports.JobStateV1();
        return rc switch
        {
            (int)AbiError.Ok => JobState.Running,
            (int)AbiError.NotFound => JobState.Cancelled,
            (int)AbiError.Timeout => JobState.TimedOut,
            _ => throw new HostCallException("job_state_v1", rc),
        };
    }

    // Wire: CBOR JobStartInput {0: name, 1: params, 2: on_complete?} - an
    // absent on_complete is omitted.
    internal static byte[] EncodeStartInput(string name, Value parameters, string? onComplete)
    {
        var w = new CborWriter(128);
        w.WriteMapHeader(onComplete == null ? 2 : 3);
        w.WriteUInt(0);
        w.WriteText(name);
        w.WriteUInt(1);
        parameters.Encode(w);
        if (onComplete != null)
        {
            w.WriteUInt(2);
            w.WriteText(onComplete);
        }
        return w.ToArray();
    }

    // Wire: CBOR JobCancelInput {0: job_id}.
    internal static byte[] EncodeCancelInput(string jobId)
    {
        var w = new CborWriter(32 + jobId.Length);
        w.WriteMapHeader(1);
        w.WriteUInt(0);
        w.WriteText(jobId);
        return w.ToArray();
    }
}

// -----------------------------------------------------------------------------
// Services + Tools
// -----------------------------------------------------------------------------

public static class Services
{
    /// <summary>
    /// Sends a prompt to a registered service or alias; it reaches the
    /// backend as the user message, as is. Returns the reply map (status,
    /// text or embeddings, model, ...). Requires the "service" permission.
    /// </summary>
    public static Value CallPrompt(string serviceName, string prompt) =>
        Send(serviceName, EncodeInput(0, w => w.WriteText(prompt)));

    /// <summary>
    /// Sends a structured request (a text-keyed map with a JSON form) to a
    /// registered service or alias. Returns the reply map. Requires the
    /// "service" permission.
    /// </summary>
    public static Value Call(string serviceName, Value body) =>
        Send(serviceName, EncodeInput(1, body.Encode));

    // Wire: ServiceRequestInput union {0: variant, 1: text | body}
    // (Prompt = 0, Body = 1 in wire-numbers.lock).
    internal static byte[] EncodeInput(uint variant, Action<CborWriter> writePayload)
    {
        var w = new CborWriter(64);
        w.WriteMapHeader(2);
        w.WriteUInt(0);
        w.WriteUInt(variant);
        w.WriteUInt(1);
        writePayload(w);
        return w.ToArray();
    }

    // Called once: a retry would send the request again.
    private static unsafe Value Send(string serviceName, byte[] input)
    {
        var svc = HostCalls.Utf8(serviceName);
        fixed (byte* sp = svc)
        {
            int svcPtr = (int)sp;
            int svcLen = svc.Length;
            var result = HostCalls.CallOnce(
                (inPtr, inLen, outPtr, outCap, outLenPtr) => HostImports.ServiceRequest(
                    svcPtr, svcLen, inPtr, inLen, outPtr, outCap, outLenPtr),
                input,
                HostCalls.ServiceOutCap);
            if (result.Code != 0)
            {
                throw new HostCallException("service_request", result.Code);
            }
            return Value.Decode(new CborReader(result.Data));
        }
    }
}

public static class Tools
{
    /// <summary>
    /// Registers one of this addon's tools for LLM tool calling. `parameters`
    /// and `returnSchema` are JSON Schema documents as text-keyed maps; a
    /// schema without a JSON form is refused.
    /// </summary>
    public static unsafe void Register(
        string name,
        string description,
        Value parameters,
        Value? returnSchema = null,
        IReadOnlyList<string>? keywords = null)
    {
        var input = EncodeRegisterInput(name, description, parameters, returnSchema, keywords);
        int rc;
        fixed (byte* p = input)
        {
            rc = HostImports.ToolRegister((int)p, input.Length);
        }
        if (rc != 0)
        {
            throw new HostCallException("tool_register", rc);
        }
    }

    // Wire: CBOR ToolRegisterInput {0: name, 1: description, 2: parameters,
    // 3: return_schema?, 4: [keyword]} - an absent return_schema is omitted.
    internal static byte[] EncodeRegisterInput(
        string name,
        string description,
        Value parameters,
        Value? returnSchema,
        IReadOnlyList<string>? keywords)
    {
        var w = new CborWriter(256);
        w.WriteMapHeader(returnSchema == null ? 4 : 5);
        w.WriteUInt(0);
        w.WriteText(name);
        w.WriteUInt(1);
        w.WriteText(description);
        w.WriteUInt(2);
        parameters.Encode(w);
        if (returnSchema != null)
        {
            w.WriteUInt(3);
            returnSchema.Encode(w);
        }
        w.WriteUInt(4);
        w.WriteArrayHeader(keywords?.Count ?? 0);
        foreach (var keyword in keywords ?? System.Array.Empty<string>())
        {
            w.WriteText(keyword);
        }
        return w.ToArray();
    }
}
