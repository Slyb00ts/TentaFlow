// ===== File: ServerFn.cs - server functions of a C# addon (SPEC §3.8) =====
// A static method marked [ServerFn] is a function the addon's client module
// calls through Core. The source generator (Generators/) turns each one into
// the export `tf_srv__<name>` (plus `tf_auth__<name>` for a mutation) and the
// descriptor element that ends up in `server_fns.cbor` of `dotnet publish`.
// The wire forms are the Rust SDK's (`server_fn.rs`): the call input is the
// canonical CBOR of the arguments, the reply the union {0: 0, 1: T} (Ok) or
// {0: 1, 1: E} (Err), and who calls comes only from `call_context_v1`.

#nullable enable

using System;
using System.ComponentModel;
using TentaFlow.Sdk.Cbor;
using TentaFlow.Sdk.Components;

namespace TentaFlow.Sdk;

/// <summary>
/// Marks <c>static ServerFnResult Name(ServerCx cx, Value args)</c> as a
/// server function. The wire name is the method name in snake_case
/// (<c>SetGreeting</c> → <c>set_greeting</c>), 1-64 of <c>[a-z0-9_]</c>.
/// </summary>
[AttributeUsage(AttributeTargets.Method, AllowMultiple = false, Inherited = false)]
public sealed class ServerFnAttribute : Attribute
{
    /// <summary>Lane of the call on the panel's queue (Core's `ActionLane`).</summary>
    public ActionLane Lane { get; set; } = ActionLane.Serial;

    /// <summary>Largest encoded argument, 1 B - 512 KiB.</summary>
    public int MaxArgBytes { get; set; } = ServerFnLimits.DefaultMaxArgBytes;

    /// <summary>Largest encoded reply, 1 B - 64 KiB.</summary>
    public int MaxReplyBytes { get; set; } = ServerFnLimits.DefaultMaxReplyBytes;

    /// <summary>
    /// The function changes state: Core runs it at most once per idempotency
    /// key and needs <see cref="Replay"/> to re-authorize a replayed key.
    /// </summary>
    public bool Mutates { get; set; }

    /// <summary>
    /// Name of a <c>static bool Name(ServerCx cx, Value args)</c> in the same
    /// type that authorizes a replay; required with <see cref="Mutates"/>.
    /// </summary>
    public string? Replay { get; set; }

    /// <summary>Calls per second Core admits per user; 0 = no limit of its own.</summary>
    public int RatePerSecond { get; set; }
}

/// <summary>The per-function bounds of `tentaflow-sdk-spec` client_module.rs.</summary>
public static class ServerFnLimits
{
    public const int DefaultMaxArgBytes = 16 * 1024;
    public const int DefaultMaxReplyBytes = 32 * 1024;
    public const int MaxArgBytes = 512 * 1024;
    public const int MaxReplyBytes = 64 * 1024;
}

/// <summary>What kind of call <see cref="ServerCx"/> describes (wire numbers of `CallContextKind`).</summary>
public enum CallContextKind : byte
{
    Action = 0,
    ServerCall = 1,
    AuthReplay = 2,
    PanelOpen = 3,
    Job = 4,
    Completion = 5,
}

/// <summary>
/// The trusted context of the call in progress, from Core's stamp: who calls,
/// from which panel and epoch. Arguments never carry it.
/// </summary>
public sealed class ServerCx
{
    /// <summary>Room for a call context before the host asks for more.</summary>
    private const int ContextBuffer = 512;

    public string UserId { get; }
    public ulong PanelEpoch { get; }
    public string PanelId { get; }
    /// <summary>Locale the panel was opened with; null when no open panel matches.</summary>
    public string? Locale { get; }
    public CallContextKind Kind { get; }

    private ServerCx(string userId, ulong panelEpoch, string panelId, string? locale, CallContextKind kind)
    {
        UserId = userId;
        PanelEpoch = panelEpoch;
        PanelId = panelId;
        Locale = locale;
        Kind = kind;
    }

    /// <summary>
    /// Decodes `CallContext {0: user_id, 1: panel_epoch, 2: panel_id,
    /// 3?: locale, 4: kind}`: canonical (shortest headers), keys in order,
    /// no unknown key.
    /// </summary>
    internal static ServerCx Decode(byte[] bytes)
    {
        var r = new CborReader(bytes);
        int n = r.ReadMapHeader();
        if (n != 4 && n != 5)
        {
            throw new FormatException("CallContext: expected 4 or 5 fields");
        }
        Expect(r, 0);
        string userId = r.ReadText();
        Expect(r, 1);
        ulong epoch = r.ReadUInt();
        Expect(r, 2);
        string panelId = r.ReadText();
        string? locale = null;
        if (n == 5)
        {
            Expect(r, 3);
            locale = r.ReadText();
        }
        Expect(r, 4);
        ulong kind = r.ReadUInt();
        if (kind > (ulong)CallContextKind.Completion)
        {
            throw new FormatException($"CallContext: unknown kind {kind}");
        }
        if (!r.AtEnd)
        {
            throw new FormatException("CallContext: trailing bytes");
        }
        // The reader accepts any header width; only the shortest form is
        // canonical, and writing the fields back must give the same bytes.
        var w = new CborWriter();
        w.WriteMapHeader(n);
        w.WriteUInt(0);
        w.WriteText(userId);
        w.WriteUInt(1);
        w.WriteUInt(epoch);
        w.WriteUInt(2);
        w.WriteText(panelId);
        if (locale != null)
        {
            w.WriteUInt(3);
            w.WriteText(locale);
        }
        w.WriteUInt(4);
        w.WriteUInt(kind);
        if (!w.ToArray().AsSpan().SequenceEqual(bytes))
        {
            throw new FormatException("CallContext: not canonical");
        }
        return new ServerCx(userId, epoch, panelId, locale, (CallContextKind)kind);
    }

    private static void Expect(CborReader r, ulong key)
    {
        if (r.ReadUInt() != key)
        {
            throw new FormatException($"CallContext: expected key {key}");
        }
    }

    /// <summary>The context of the current call; null outside a stamped UI call.</summary>
    internal static unsafe ServerCx? Current()
    {
        var buf = new byte[ContextBuffer];
        for (int attempt = 0; attempt < 2; attempt++)
        {
            int len = 0;
            int rc;
            fixed (byte* p = buf)
            {
                rc = HostImports.CallContextV1((int)p, buf.Length, (int)(&len));
            }
            if (rc == (int)AbiError.OutputBufferTooSmall && len > buf.Length)
            {
                buf = new byte[len];
                continue;
            }
            if (rc != 0 || len < 0 || len > buf.Length)
            {
                return null;
            }
            try
            {
                return Decode(buf.AsSpan(0, len).ToArray());
            }
            catch (FormatException)
            {
                return null;
            }
        }
        return null;
    }
}

/// <summary>A server function's answer: the domain result, Ok or Err.</summary>
public readonly struct ServerFnResult
{
    private const ulong OkTag = 0;
    private const ulong ErrTag = 1;

    private readonly ulong _tag;
    private readonly Value _value;

    private ServerFnResult(ulong tag, Value value)
    {
        _tag = tag;
        _value = value;
    }

    public static ServerFnResult Ok(Value value) => new(OkTag, value);

    /// <summary>A domain error; travels to the client as the Err of its result.</summary>
    public static ServerFnResult Err(Value error) => new(ErrTag, error);

    /// <summary>The union {0: tag, 1: value}.</summary>
    internal byte[] Encode()
    {
        var w = new CborWriter();
        w.WriteMapHeader(2);
        w.WriteUInt(0);
        w.WriteUInt(_tag);
        w.WriteUInt(1);
        w.WriteEncoded((_value ?? Value.Null()).ToCborBytes());
        return w.ToArray();
    }
}

/// <summary>
/// Bodies of the generated exports. Return codes are `FN_RC_*` and
/// `AUTH_REPLAY_*` of `tentaflow-sdk-spec` client_module.rs.
/// </summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public static unsafe class ServerFnRuntime
{
    private const int RcOk = 0;
    private const int RcBadInput = 1;
    private const int RcFailed = 2;
    private const int RcOutputTooSmall = 3;
    private const int AuthAllow = 0;
    private const int AuthDeny = 1;

    /// <summary>
    /// Canonical CBOR, one item, nothing after it. The SDK's encoder is
    /// canonical, so a value that re-encodes to other bytes was not.
    /// </summary>
    internal static Value? DecodeArgs(int ptr, int len, int maxArgBytes)
    {
        if (len < 0 || len > maxArgBytes || (len > 0 && ptr == 0))
        {
            return null;
        }
        var bytes = len == 0 ? System.Array.Empty<byte>() : new ReadOnlySpan<byte>((void*)ptr, len).ToArray();
        try
        {
            var r = new CborReader(bytes);
            var value = Value.Decode(r);
            return r.AtEnd && value.ToCborBytes().AsSpan().SequenceEqual(bytes) ? value : null;
        }
        catch (Exception e) when (e is FormatException or InvalidOperationException or OverflowException)
        {
            return null;
        }
    }

    /// <summary>Body of `tf_srv__&lt;name&gt;`.</summary>
    public static int Run(
        int argsPtr, int argsLen, int outPtr, int outCap, int outLenPtr,
        int maxArgBytes, Func<ServerCx, Value, ServerFnResult> function)
    {
        var args = DecodeArgs(argsPtr, argsLen, maxArgBytes);
        if (args is null)
        {
            return RcBadInput;
        }
        var cx = ServerCx.Current();
        if (cx is null || cx.Kind != CallContextKind.ServerCall)
        {
            return RcFailed;
        }
        byte[] reply;
        try
        {
            reply = function(cx, args).Encode();
        }
        catch (Exception e)
        {
            try
            {
                Log.Error($"server function failed: {e.GetType().Name}");
            }
            catch
            {
                // Logging must never mask the failure code.
            }
            return RcFailed;
        }
        *(int*)outLenPtr = reply.Length;
        if (reply.Length > outCap)
        {
            return RcOutputTooSmall;
        }
        reply.AsSpan().CopyTo(new Span<byte>((void*)outPtr, outCap));
        return RcOk;
    }

    /// <summary>Body of `tf_auth__&lt;name&gt;`: anything but true refuses the replay.</summary>
    public static int AuthReplay(
        int argsPtr, int argsLen, int maxArgBytes, Func<ServerCx, Value, bool> authorize)
    {
        var args = DecodeArgs(argsPtr, argsLen, maxArgBytes);
        var cx = ServerCx.Current();
        if (args is null || cx is null || cx.Kind != CallContextKind.AuthReplay)
        {
            return AuthDeny;
        }
        try
        {
            return authorize(cx, args) ? AuthAllow : AuthDeny;
        }
        catch
        {
            return AuthDeny;
        }
    }
}
