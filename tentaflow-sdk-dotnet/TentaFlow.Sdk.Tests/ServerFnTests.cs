// ===== File: ServerFnTests.cs - [ServerFn] generator output against the Rust contract =====
// SampleServerFns declares the same two functions as the Rust goldens
// `server_fn_greet` / `server_fn_set_greeting` (tentaflow-sdk-spec/tests/dotnet_golden.rs); the
// generator and build/TentaFlow.ServerFns.targets run on this project like on
// an addon, so the server_fns.cbor beside the test assembly is the file a
// published addon carries.

#nullable enable

using System;
using System.IO;
using TentaFlow.Sdk;
using TentaFlow.Sdk.Components;
using Xunit;

namespace TentaFlow.Sdk.Tests;

internal static class SampleServerFns
{
    [ServerFn(Lane = ActionLane.Latest, MaxArgBytes = 256)]
    internal static ServerFnResult Greet(ServerCx cx, Value args) =>
        ServerFnResult.Ok(Value.Text(cx.UserId));

    [ServerFn(Mutates = true, Replay = nameof(MaySetGreeting), RatePerSecond = 2)]
    internal static ServerFnResult SetGreeting(ServerCx cx, Value args) =>
        ServerFnResult.Ok(Value.Null());

    internal static bool MaySetGreeting(ServerCx cx, Value args) => true;
}

public class ServerFnTests
{
    private static string Vector(string name)
    {
        var path = Path.Combine(AppContext.BaseDirectory, "golden", "vectors.txt");
        foreach (var line in File.ReadAllLines(path))
        {
            var parts = line.Split(' ', 2);
            if (parts[0] == name)
            {
                return parts[1].Trim();
            }
        }
        throw new InvalidOperationException($"no golden vector {name}");
    }

    [Fact]
    public void DescriptorFileMatchesRustElements()
    {
        var file = File.ReadAllBytes(Path.Combine(AppContext.BaseDirectory, "server_fns.cbor"));
        // The elements concatenated in name order, like wasm-ld joins the Rust ones.
        Assert.Equal(Vector("server_fn_greet") + Vector("server_fn_set_greeting"),
            Convert.ToHexStringLower(file));
    }

    [Fact]
    public void CallContextAndResultMatchRustWire()
    {
        var cx = ServerCx.Decode(Convert.FromHexString(Vector("call_context")));
        Assert.Equal(("u-1", 7UL, "main", "pl-PL", CallContextKind.ServerCall),
            (cx.UserId, cx.PanelEpoch, cx.PanelId, cx.Locale, cx.Kind));
        // The epoch 7 in a one-byte-wide header instead of the head byte.
        var wide = Vector("call_context").Replace("010702", "01180702");
        Assert.Throws<FormatException>(() => ServerCx.Decode(Convert.FromHexString(wide)));
        Assert.Equal(Vector("server_fn_result_ok"),
            Convert.ToHexStringLower(ServerFnResult.Ok(Value.Text("note")).Encode()));
        Assert.Equal(Vector("server_fn_result_ok_null"),
            Convert.ToHexStringLower(ServerFnResult.Ok(Value.Null()).Encode()));
        Assert.Equal(Vector("server_fn_result_err"),
            Convert.ToHexStringLower(ServerFnResult.Err(Value.UInt(1)).Encode()));
    }
}
