// ===== File: Program.cs - hello-dotnet smoke addon =====
// End-to-end proof of the .NET addon toolchain: lifecycle exports, storage
// round-trip, logging, tool dispatch and a CBOR UI panel rendered through
// ui_render_cbor.

#nullable enable

using System;
using System.Collections.Generic;
using System.Runtime.CompilerServices;
using TentaFlow.Sdk;
using TentaFlow.Sdk.Components;
using WireValue = TentaFlow.Sdk.Components.Value;

namespace HelloDotnet;

internal static class Boot
{
    [ModuleInitializer]
    internal static void Init() => AddonRuntime.Register(new HelloAddon());
}

internal sealed class HelloAddon : AddonBase
{
    private const string AddonId = "hello-dotnet";
    private const string PanelId = "main";
    private const string SlotId = "content";

    public override void OnStart()
    {
        Log.Info("hello-dotnet addon started (.NET NativeAOT-LLVM, wasm32-wasip1)");
    }

    public override void OnPanelOpen(string panelId, ulong epoch, PanelOpenContext? context)
    {
        if (panelId != PanelId)
        {
            return;
        }
        SendShell(epoch);
        SendContent(epoch);
    }

    public override WireValue OnRequest(ToolRequest request) => request.Tool switch
    {
        "echo" => HandleEcho(request),
        "test_storage" => HandleStorage(request),
        _ => WireValue.MapOf(("ok", WireValue.Bool(false)), ("error", WireValue.Text("unknown tool"))),
    };

    private static string TextParam(ToolRequest request, string name, string fallback) =>
        request.Param(name) is { Kind: WireValue.ValueKind.Text } v ? v.AsText : fallback;

    private static WireValue HandleEcho(ToolRequest request) =>
        Ok(WireValue.MapOf(("echo", WireValue.Text(TextParam(request, "text", "")))));

    private static WireValue HandleStorage(ToolRequest request)
    {
        string key = TextParam(request, "key", "k");
        string value = TextParam(request, "value", "");
        Storage.Set(key, value);
        string? readBack = Storage.Get(key);
        return Ok(WireValue.MapOf(
            ("written", WireValue.Text(value)),
            ("read", readBack is null ? WireValue.Null() : WireValue.Text(readBack)),
            ("match", WireValue.Bool(readBack == value))));
    }

    private static WireValue Ok(WireValue data) =>
        WireValue.MapOf(("ok", WireValue.Bool(true)), ("data", data));

    private void SendShell(ulong epoch)
    {
        var layout = new Stack
        {
            Id = "root",
            Gap = Spacing.Md,
            Align = FlexAlign.Stretch,
            Children = new List<Component>
            {
                new Heading
                {
                    Id = "title",
                    Content = Bind.Lit("Hello from .NET"),
                    Level = 2,
                },
                new Inspector
                {
                    Id = "content-host",
                    Title = Bind.Lit("Hello .NET"),
                    ContentSlot = SlotId,
                },
            },
        };
        Ui.Render(new PanelShell
        {
            AddonId = AddonId,
            PanelId = PanelId,
            PanelEpoch = epoch,
            Layout = layout,
            Slots = new List<SlotDecl>
            {
                new()
                {
                    Id = SlotId,
                    Semantics = SlotSemantics.MainContent,
                    DefaultState = SlotDefault.Loading,
                    CachePolicy = CachePolicy.None,
                    Visibility = SlotVisibility.Always,
                },
            },
        });
    }

    private void SendContent(ulong epoch)
    {
        var fragment = new Stack
        {
            Id = "content-root",
            Gap = Spacing.Sm,
            Align = FlexAlign.Stretch,
            Children = new List<Component>
            {
                new Text
                {
                    Id = "greeting",
                    Content = Bind.Lit("This panel was rendered by a C# addon."),
                    Style = TextStyle.Body,
                },
                new Text
                {
                    Id = "runtime-info",
                    Content = Bind.Lit("Runtime: .NET NativeAOT-LLVM → wasm32-wasip1"),
                    Style = TextStyle.Caption,
                    Tone = Tone.Muted,
                },
            },
        };
        Ui.Render(new SlotContent
        {
            AddonId = AddonId,
            PanelId = PanelId,
            PanelEpoch = epoch,
            SlotId = SlotId,
            Fragment = fragment,
        });
    }
}
